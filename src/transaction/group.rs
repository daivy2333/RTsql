//! change ms60-cross-file-commit Iteration 001 / Cycle 000（T7）：语句无关的
//! 组协议原语（R1、R2 / design D11）。
//!
//! 原语入参 = `Arc<Database>` + 该库内已开启的事务 id——不触碰语句层，不解析
//! SQL。组注册表 = 各成员库的 per-db 未决组集合（T6 登记面）+ 组 id 的进程内
//! 单调分配（A13）；协调者自身无跨调用状态。跨会话持久组注册表不存在（禁令：
//! A13 内存单调）。
//!
//! 流程（Implementation Guidance 钉死形态）：
//! - **决议前段**：逐成员 `GroupPrepare` 追加 + 检查等待，持取消守卫——外部
//!   future 被丢弃（S5 决议前取消）或成员准备失败即按既有中止路径 unwind
//!   全员；unwind 只写本地 `AbortTxn`（R2 机制文 = 既有中止路径），不写
//!   `GroupDecision(abort)`。
//! - **决议**：主库 `GroupDecision(commit)` 追加 + 检查等待——持久化完成即
//!   终局（此后放弃不再回滚）。
//! - **决议后段**：逐成员 `CommitTxn` 追加 + 检查等待 + 版本标 committed +
//!   出活跃集 + 清册，在**分离 task** 中驱动——外部 future 丢弃不取消（S5
//!   决议后丢弃 → 提交完成）；成员提交批失败（整批丢弃）时跳过其本地提交并
//!   保留其未决组登记（T6 门控继续保住准备记录，恢复决议判定自愈——S10）。

use super::group_window::{pause_after_group_decision, pause_after_group_prepare};
use crate::database::Database;
use crate::wal::{GroupVerdict, WALBuffer, WalRecord};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// 组 id 分配（A13：会话内单调；进程内全局唯一——并发协调者不撞 id）。
static NEXT_GROUP_ID: AtomicU64 = AtomicU64::new(1);

fn next_group_id() -> u64 {
    NEXT_GROUP_ID.fetch_add(1, Ordering::SeqCst)
}

fn unix_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// 组内一个成员：库句柄 + 该库内已开启的事务 id（D11）。
#[derive(Clone)]
pub struct GroupMember {
    pub db: Arc<Database>,
    pub tx_id: u64,
}

/// 组提交失败（T7）。决议前段的失败都是终局：错误返回即「本组未生效」（取消
/// 守卫 / 显式 unwind 已按既有中止路径回滚全员）。决议持久化成功后本原语不再
/// 返回错误——决议后段分离驱动，参与者侧的提交失败由恢复决议判定自愈（S10）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupCommitError {
    /// 某成员的准备记录未能持久化（检查等待 `Err`——含整批丢弃）。
    PrepareFailed {
        group_id: u64,
        tx_id: u64,
        source: String,
    },
    /// 主库决议记录未能持久化（确定失败）。
    DecisionFailed { group_id: u64, source: String },
    /// 主库决议记录写盘结果未知（MS70 T2）——不得 unwind/中止成员，保留
    /// 未决组登记，由恢复判定终局。
    DecisionOutcomeUnknown {
        group_id: u64,
        tx_id: u64,
        source: String,
    },
    /// 成员没有 WAL 通道（只读 / 内存库不能作为组成员）。
    NoWalChannel { tx_id: u64 },
}

impl std::fmt::Display for GroupCommitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GroupCommitError::PrepareFailed {
                group_id,
                tx_id,
                source,
            } => write!(
                f,
                "group {group_id} prepare failed for tx {tx_id}: {source}"
            ),
            GroupCommitError::DecisionFailed { group_id, source } => {
                write!(f, "group {group_id} decision failed: {source}")
            }
            GroupCommitError::DecisionOutcomeUnknown {
                group_id,
                tx_id,
                source,
            } => write!(
                f,
                "group {group_id} decision outcome unknown for tx {tx_id}: {source}"
            ),
            GroupCommitError::NoWalChannel { tx_id } => {
                write!(f, "group member tx {tx_id} has no WAL channel")
            }
        }
    }
}

impl std::error::Error for GroupCommitError {}

/// 决议前段的取消守卫（`ResumeOnDrop` 先例，database.rs）：Drop 时把 unwind
/// 排上运行时——外部 future 被丢弃（S5 决议前取消）即全员走既有中止路径。
/// 不写 `GroupDecision(abort)`（R2：本地 `AbortTxn` 使恢复分类直接判中止、
/// 无决议查询）。
struct PreparePhaseGuard {
    roster: Vec<GroupMember>,
    group_id: u64,
    armed: bool,
}

impl PreparePhaseGuard {
    fn arm(roster: Vec<GroupMember>, group_id: u64) -> Self {
        Self {
            roster,
            group_id,
            armed: true,
        }
    }

    /// 显式 unwind 已完成（或决议已持久）——解除守卫，`Drop` 不再 unwind。
    fn disarm(&mut self) {
        self.armed = false;
        self.roster.clear();
    }
}

impl Drop for PreparePhaseGuard {
    fn drop(&mut self) {
        if !self.armed || self.roster.is_empty() {
            return;
        }
        let roster = std::mem::take(&mut self.roster);
        let group_id = self.group_id;
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                unwind_members(&roster, group_id).await;
            });
        }
    }
}

/// 成员的 WAL 通道。
fn wal_channel(member: &GroupMember) -> Result<Arc<WALBuffer>, GroupCommitError> {
    member
        .db
        .wal_buffer
        .clone()
        .ok_or(GroupCommitError::NoWalChannel {
            tx_id: member.tx_id,
        })
}

/// 单成员既有中止路径（`Database::rollback` 的解析同型：按该库
/// `tx_version_tables` 解析表元数据后 `abort_by_id`）。MS60 Iter003（T9）
/// pub(crate)：组回滚分流（`Database::rollback`）复用同一既有中止路径，
/// 语义与签名不变。
pub(crate) async fn abort_member(member: &GroupMember) {
    let mut tables = HashMap::new();
    for name in member
        .db
        .transaction_manager
        .tx_version_tables(member.tx_id)
        .await
        .keys()
    {
        if let Ok(meta) = member.db.table_manager.get_table(name).await {
            tables.insert(name.clone(), meta);
        }
    }
    // 中止失败（I/O 形态）不改变协议结果：决议未持久化的成员在恢复期按未提交
    // 中性化兜底（mark_uncommitted_aborted 与 AbortTxn 分类双保险）。
    let _ = member
        .db
        .transaction_manager
        .abort_by_id(member.tx_id, &member.db.buffer_pool, &tables)
        .await;
    // MS70 T6（ISS88）：只有 abort 清理完成（阶段已清除）才释放成员写闸门；
    // 中止失败保留闸门并登记到成员自身库的可重试回收路径，后续触发点重试
    // 清理成功后释放闸门（不静默丢弃、不提前释放）。
    if !member
        .db
        .transaction_manager
        .has_live_phase(member.tx_id)
    {
        member.db.release_terminal_write_gates(member.tx_id);
    } else {
        member
            .db
            .transaction_manager
            .register_abandoned(member.tx_id);
    }
}

/// unwind：全员走既有中止路径 + 清册（T6 注销面）。R2 的唯一回滚机制。
async fn unwind_members(roster: &[GroupMember], group_id: u64) {
    for member in roster {
        abort_member(member).await;
        member.db.unregister_pending_group(group_id);
    }
}

/// 决议后段的成员提交（MS70 T5 / ISS113）：`CommitTxn` 入队
///（`enqueue_commit_checked` 原子步）即提交点，此后等待持久确认；整个成员
/// 本地终局（等待持久 → 版本提交标记 → `commit_by_id`/活跃移除 → 终局写
/// 闸门释放 → 自身 pending 组登记注销）在成员自身 `session_gate` 下执行，
/// 并发 checkpoint 只能看到提交前 pending 错误或页已标提交可安全 flush。
/// 主库（`is_primary`）的未决组登记留给协调者在全员本地终局成功后注销；
/// 失败/未知/未收敛保留登记。本函数运行在分离终局任务中，外部调用方 future
/// 丢弃不取消；确定失败/未知结果不写 `AbortTxn`。返回是否完成本地终局。
async fn commit_member(member: &GroupMember, group_id: u64, is_primary: bool) -> bool {
    let wal = match wal_channel(member) {
        Ok(wal) => wal,
        Err(_) => return false,
    };
    let session_guard = wal.session_gate_owned().lock_owned().await;
    let record = WalRecord::CommitTxn {
        tx_id: member.tx_id,
        timestamp: unix_millis(),
    };
    #[cfg(test)]
    crate::transaction::commit_window::pause_before_durable(wal.wal_path()).await;
    let prepared = match wal.enqueue_commit_checked(record, member.tx_id).await {
        Ok(prepared) => prepared,
        Err(e) => {
            if matches!(e, crate::wal::WalError::WriteOutcomeUnknown(_)) {
                member
                    .db
                    .transaction_manager
                    .mark_indeterminate(member.tx_id)
                    .await;
            }
            drop(session_guard);
            return false;
        }
    };
    member
        .db
        .transaction_manager
        .mark_committing(member.tx_id);
    let wait_result = prepared.wait(&wal).await;
    if wait_result.is_ok() {
        #[cfg(test)]
        crate::transaction::commit_window::pause_after_durable(wal.wal_path()).await;
    }
    if let Err(e) = wait_result {
        if matches!(e, crate::wal::WalError::WriteOutcomeUnknown(_)) {
            member
                .db
                .transaction_manager
                .mark_indeterminate(member.tx_id)
                .await;
        }
        drop(session_guard);
        return false;
    }
    // `CommitTxn` 已持久——后续失败不再影响恢复结论（恢复按 WAL 分类重放），
    // 仅影响本会话的内存可见性；保守保留未决组登记。
    if member
        .db
        .transaction_manager
        .commit_mark_versions(member.tx_id, &member.db.buffer_pool)
        .await
        .is_err()
    {
        member
            .db
            .transaction_manager
            .mark_committed_pending(member.tx_id)
            .await;
        drop(session_guard);
        return false;
    }
    if member
        .db
        .transaction_manager
        .commit_by_id(member.tx_id)
        .await
        .is_err()
    {
        drop(session_guard);
        return false;
    }
    // MS70 T6：成员终局本地提交完成（阶段已清除）后才释放其写闸门。
    member.db.release_terminal_write_gates(member.tx_id);
    if !is_primary {
        member.db.unregister_pending_group(group_id);
    }
    drop(session_guard);
    true
}

/// 组协调者原语（T7 / R1、R2）。语句无关：调用方自行完成各成员的
/// `begin` / `execute_in_tx` 写入后驱动 [`GroupCoordinator::commit_group`]。
#[derive(Debug, Default, Clone, Copy)]
pub struct GroupCoordinator;

impl GroupCoordinator {
    pub fn new() -> Self {
        Self
    }

    /// 两阶段组提交。返回分配的组 id（A13）。
    ///
    /// 入参取所有权（D11 的 `Arc<Database>` + 事务 id 对）：调用方按需克隆
    /// `GroupMember`（`Arc` 廉价），原语可被 `tokio::spawn` 驱动——取消测试
    /// 经 `JoinHandle::abort` 在暂停点丢弃 future（取消守卫随即 unwind）。
    ///
    /// 未决组登记先于准备记录追加（先落册后落记录，堵截断窗口）；注销后于
    /// 成员终局持久（决议后段逐成员出册——本地提交未持久化的成员保留登记，
    /// T6 门控继续生效）。
    pub async fn commit_group(
        &self,
        primary: GroupMember,
        participants: Vec<GroupMember>,
    ) -> Result<u64, GroupCommitError> {
        let group_id = next_group_id();
        // 主库路径在 move 进 roster 前捕获（准备记录与两枚暂停点共用）。
        let primary_path = primary.db.path().to_string_lossy().into_owned();
        let primary_db_path = primary.db.path().to_path_buf();
        let primary_tx_id = primary.tx_id;
        let mut roster = Vec::with_capacity(participants.len() + 1);
        roster.push(primary);
        roster.extend(participants);

        // 成员通道先验：无 WAL 通道的成员直接拒绝（未登记、未落记录）。
        for member in &roster {
            wal_channel(member)?;
        }

        // 先落册后落记录（T6 语义）：全员登记未决组（幂等）。
        for member in &roster {
            member.db.register_pending_group(group_id);
        }

        // 决议前段（持取消守卫）：逐成员 GroupPrepare 追加 + 检查等待。
        let mut guard = PreparePhaseGuard::arm(roster.clone(), group_id);
        for member in &roster {
            let wal = wal_channel(member)?;
            let record = WalRecord::GroupPrepare {
                tx_id: member.tx_id,
                group_id,
                primary_path: primary_path.clone(),
            };
            if let Err(e) = wal.append_and_wait_checked(record, member.tx_id).await {
                // 显式失败路径：unwind（等待完成——成员活跃集清空）后返回。
                unwind_members(&roster, group_id).await;
                guard.disarm();
                return Err(GroupCommitError::PrepareFailed {
                    group_id,
                    tx_id: member.tx_id,
                    source: e.to_string(),
                });
            }
        }

        // 暂停点一：组准备持久后 / 决议前（一次消费，默认不生效）。
        pause_after_group_prepare(&primary_db_path).await;

        // 主库决议 + 检查等待——持久化完成即终局。
        let wal = wal_channel(&roster[0])?;
        let decision = WalRecord::GroupDecision {
            group_id,
            verdict: GroupVerdict::Commit,
            participants: roster.iter().map(|m| m.tx_id).collect(),
            timestamp: unix_millis(),
        };
        if let Err(e) = wal.append_and_wait_checked(decision, primary_tx_id).await {
            if matches!(e, crate::wal::WalError::WriteOutcomeUnknown(_)) {
                // MS70 T2：决议写盘结果未知——不 unwind/不中止任何成员，
                // 保留未决组登记；guard 解除以免 Drop 触发 unwind。
                guard.disarm();
                return Err(GroupCommitError::DecisionOutcomeUnknown {
                    group_id,
                    tx_id: primary_tx_id,
                    source: e.to_string(),
                });
            }
            unwind_members(&roster, group_id).await;
            guard.disarm();
            return Err(GroupCommitError::DecisionFailed {
                group_id,
                source: e.to_string(),
            });
        }

        // 决议已持久 → 解除取消守卫（此后放弃不再回滚——决议即终局）。
        guard.disarm();
        // MS70 T5：决议持久即全员提交终局——标记 Committing 终局保护，回收/
        // 中止不得对已提交成员写 AbortTxn 或清理版本。
        for member in &roster {
            member
                .db
                .transaction_manager
                .mark_group_committed_terminal(member.tx_id);
        }

        // 决议后段分离驱动（detached——外部 future 丢弃不取消，S5 决议后丢弃
        // → 提交完成）。ISS113：主库未决组登记保留至全员本地提交完成；任一
        // 成员失败/未知/未收敛则保留，由恢复决议自愈兜底。
        let members = roster.clone();
        let statement_scope = crate::diagnostics::capture_statement_scope();
        tokio::spawn(async move {
            crate::diagnostics::with_statement_scope(statement_scope, async move {
                let mut all_completed = true;
                for (index, member) in members.iter().enumerate() {
                    if !commit_member(member, group_id, index == 0).await {
                        all_completed = false;
                    }
                }
                if all_completed {
                    if let Some(primary) = members.first() {
                        primary.db.unregister_pending_group(group_id);
                    }
                }
            })
            .await;
        });

        // 暂停点二：决议持久后 / 参与者提交前——分离段已派出，丢弃本 future
        // 不影响参与者提交（S5 决议后丢弃的定位点）。
        pause_after_group_decision(&primary_db_path).await;

        Ok(group_id)
    }
}
