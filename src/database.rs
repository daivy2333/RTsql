//! Database coordinator - wires together all RTsql components
//!
//! M7: Single entry point for opening databases, creating tables, and executing SQL.
//! M11: WAL integration for crash recovery.

use crate::executor::query_budget::SharedBudget;
use crate::executor::{PhysicalPlan, Value};
use crate::pipeline::AutoCommitWriteGate;
use crate::plan_cache::PlanCache;
use crate::result::{ColumnMeta, RowCursor, SqlError, SqlOutcome};
#[cfg(feature = "crypto")]
use crate::storage::crypto::PageCipher;
#[cfg(feature = "crypto")]
use crate::storage::DerivedOpenError;
use crate::storage::{
    AsyncStorage, BufferPool, CatalogKind, ColumnType, FileStorage, IoFailPoint, IoFailPointSlot,
    MemoryStorage, Result, StorageError, TableManager, TableMeta,
};
use crate::table_stats::{ColumnStat, SessionStats};
use crate::transaction::group::{abort_member, GroupCommitError, GroupCoordinator, GroupMember};
use crate::transaction::{IsolationLevel, Snapshot, Transaction, TransactionManager};
use crate::wal::{CheckpointManager, RecoveryManager, WALBuffer, WalReader, WalRecord, WalWriter};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{oneshot, RwLock};

/// MS26 T1/D1：打开模式。`ReadWrite` 是既有全部入口的默认形态（行为逐字节
/// 不变）；`ReadOnly` 经 advisory 共享锁多读单写，WAL / checkpoint 通道
/// 结构性不存在（`readonly-open-mode` R1/R3）；`Memory` 是 MS26 T3 新增的
/// `:memory:` 形态——可写、无文件（`in-memory-database` R1/R2）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OpenMode {
    ReadWrite,
    ReadOnly,
    Memory,
}

/// MS70 T1（ISS90/R1）：提交终局结果。
///
/// - `Committed`：仅当 `CommitTxn` 确认持久、版本标 committed、活跃集移除
///   与 `tx_versions` 清理全部完成后返回。
/// - `CommittedLocalPending { unresolved_tx_ids }`：组提交决议已持久（已提交
///   终局）但本地成员未在等待窗口内收敛（T2）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitOutcome {
    Committed,
    CommittedLocalPending { unresolved_tx_ids: Vec<u64> },
}

/// MS26 T1：只读打开的 WAL 未决谓词（`readonly-open-mode` R2）。
///
/// 判定在任何页写入与恢复重放之前完成：`.wal` 不存在、为空、或仅含
/// `Checkpoint` 标记记录（干净关闭后步骤 6/7 的残留形态）放行；任何其他
/// 记录（数据重放、未提交事务）点名拒绝。只读会话不执行重放——恢复经
/// BufferPool 驱逐刷脏页落盘，只读会话无法保证不写盘。
async fn assert_no_pending_wal(
    path: &Path,
    storage: &FileStorage,
    #[cfg(feature = "crypto")] cipher: Option<Arc<PageCipher>>,
) -> Result<()> {
    let wal_path = path.with_extension("wal");
    if !wal_path.exists() {
        return Ok(());
    }
    let to_storage = |e: crate::wal::WalError| StorageError::WalError(e.to_string());
    #[cfg(feature = "crypto")]
    let mut reader = WalReader::open_with_cipher(&wal_path, cipher).map_err(to_storage)?;
    #[cfg(not(feature = "crypto"))]
    let mut reader = WalReader::open(&wal_path).map_err(to_storage)?;
    let records = match reader.read_all() {
        Ok(records) => records,
        Err(crate::wal::WalError::AuthFailed) => return sealed_wal_auth_failure(storage).await,
        Err(err) => return Err(to_storage(err)),
    };
    if records
        .iter()
        .all(|record| {
            matches!(
                record,
                WalRecord::Checkpoint { .. } | WalRecord::DbIdentity { .. }
            )
        })
    {
        return Ok(());
    }
    Err(StorageError::WalPendingRecovery(
        wal_path.display().to_string(),
    ))
}

/// 密封帧认证失败后读一页，区分错钥和帧被篡改。只读，不把页标脏，不写回。
async fn sealed_wal_auth_failure(storage: &FileStorage) -> Result<()> {
    if storage.page_count() == 0 {
        return Err(StorageError::WalError("authentication failed".into()));
    }
    match storage.read_page(crate::storage::PageId(0)).await {
        Ok(_) => Err(StorageError::WalError("authentication failed".into())),
        Err(StorageError::InvalidKey(detail)) => Err(StorageError::InvalidKey(detail)),
        Err(other) => Err(other),
    }
}

/// MS62 T2/T3：v2 库打开期配对校验（读写与只读两臂在各自既有校验之前共用；
/// `:memory:` 无文件存储天然不进入；v1 库 `pair_anchor() == None` 直接放行
/// ——不写帧、不校验，行为面逐字节不变）。
///
/// WAL 面（T2）：`.wal` 非空时首帧必须是身份帧（`DbIdentity`）且锚等于
/// 头盐，否则以「外来/孤立 WAL」语义点名两路径拒绝。身份帧缺失同样拒绝
/// ——v2 库的 WAL 生命周期（空初态写入与 `rewrite_truncate` 前置）保证
/// 非空 WAL 必有身份帧，首帧不是身份帧即外来谱系或残缺。
///
/// 位点面（T3）：位点存在且（锚 ≠ 头盐，或 v1 位点配 v2 库）→ 以「外来/
/// 陈旧位点」语义点名位点路径与 `.db` 路径拒绝——陈旧位点若被恢复按
/// 位点过滤消费会静默丢段（R3 危害面）。无位点放行。
///
/// 首帧读取的 `AuthFailed` 原样放行给后续臂：只读臂的
/// `assert_no_pending_wal` 另有错钥/篡改的定向判别，读写臂恢复路径保持
/// 既有「authentication failed」文案（校验不叠加新的指因语境）。其余首帧
/// 读取错误按残缺/损坏语义附 WAL 路径拒绝（T4 判定面的一部分）。位点
/// 读取的 `AuthFailed`（密封位点 + 错钥）原样传播——下游无位点判别面。
fn validate_wal_pair(
    path: &Path,
    storage: &FileStorage,
    #[cfg(feature = "crypto")] cipher: Option<Arc<PageCipher>>,
) -> Result<()> {
    let Some(anchor) = storage.pair_anchor() else {
        return Ok(());
    };
    let wal_path = path.with_extension("wal");
    if wal_path.exists() {
        let wal_len = std::fs::metadata(&wal_path)
            .map_err(StorageError::from)?
            .len();
        if wal_len > 0 {
            let to_storage = |e: crate::wal::WalError| StorageError::WalError(e.to_string());
            #[cfg(feature = "crypto")]
            let mut reader =
                WalReader::open_with_cipher(&wal_path, cipher.clone()).map_err(to_storage)?;
            #[cfg(not(feature = "crypto"))]
            let mut reader = WalReader::open(&wal_path).map_err(to_storage)?;
            let first = match reader.read_next_with_lsn() {
                Ok(first) => first,
                Err(crate::wal::WalError::AuthFailed) => return Ok(()),
                Err(err) => {
                    return Err(StorageError::WalError(
                        crate::wal::recovery::annotate_wal_read_error(&wal_path, err).to_string(),
                    ));
                }
            };
            let paired = matches!(
                first,
                Some((_, WalRecord::DbIdentity { pair_id })) if pair_id == anchor
            );
            if !paired {
                return Err(StorageError::WalError(format!(
                    "foreign or orphan WAL '{}': first frame is not a matching identity frame for database '{}'",
                    wal_path.display(),
                    path.display()
                )));
            }
        }
    }
    // 位点配对锚（T3）。v1 位点（锚 `None`）配 v2 库 = 外来拒绝。
    let site_path = path.with_extension("checkpoint");
    #[cfg(feature = "crypto")]
    let site = crate::wal::read_site_file_anchored_with_cipher(&site_path, cipher)
        .map_err(|e| StorageError::WalError(e.to_string()))?;
    #[cfg(not(feature = "crypto"))]
    let site = crate::wal::read_site_file_anchored(&site_path)
        .map_err(|e| StorageError::WalError(e.to_string()))?;
    if let Some(loaded) = site {
        if loaded.pair_anchor != Some(anchor) {
            return Err(StorageError::WalError(format!(
                "foreign or stale checkpoint site '{}': its pairing anchor does not match database '{}'",
                site_path.display(),
                path.display()
            )));
        }
    }
    Ok(())
}

/// MS28 T2（design D5）：FileStorage 的同步构造（锁等待 + 头校验 + KDF 均为
/// 阻塞段）在专用 `std::thread` 中执行，经 oneshot 回传——open future 在锁
/// 等待期间真实让出，CLI 阶段 1 `tokio::select!` 的信号分支可达（等待可被
/// SIGINT/SIGTERM 即时中断，分支代码零改动）。`Memory` 臂无锁无阻塞，保持
/// 内联不走本通道。`RecvError` 仅 detached 线程 panic 形态可达（线程不被
/// runtime drop 等待，取消安全随进程退出终止），映射 `StorageError::Internal`。
async fn construct_file_storage(
    mode: OpenMode,
    path: &Path,
    key: Option<&str>,
    lock_wait: Option<Duration>,
    io_failpoint: IoFailPointSlot,
) -> Result<FileStorage> {
    let path = path.to_path_buf();
    let key = key.map(str::to_string);
    let (tx, rx) = oneshot::channel();
    std::thread::spawn(move || {
        let result = match mode {
            OpenMode::ReadWrite => FileStorage::open_with_lock_io_failpoint(
                &path,
                key.as_deref(),
                lock_wait,
                io_failpoint,
            ),
            OpenMode::ReadOnly => {
                FileStorage::open_readonly_with_lock(&path, key.as_deref(), lock_wait)
            }
            // 内存臂在 open_internal 内联构造，永不达本通道。
            OpenMode::Memory => unreachable!("memory mode constructs MemoryStorage inline"),
        };
        let _ = tx.send(result);
    });
    match rx.await {
        Ok(result) => result,
        Err(e) => Err(StorageError::Internal(format!("storage init failed: {e}"))),
    }
}

/// 派生密钥的同步构造。读写把现有 failpoint 传进 `FileStorage`；只读不接收。
#[cfg(feature = "crypto")]
async fn construct_file_storage_derived(
    mode: OpenMode,
    path: &Path,
    key: [u8; 32],
    salt: [u8; 32],
    lock_wait: Option<Duration>,
    io_failpoint: IoFailPointSlot,
) -> std::result::Result<FileStorage, DerivedOpenError> {
    let path = path.to_path_buf();
    let (tx, rx) = oneshot::channel();
    std::thread::spawn(move || {
        let result = match mode {
            OpenMode::ReadWrite => FileStorage::open_derived_with_lock_io_failpoint(
                &path,
                key,
                salt,
                lock_wait,
                io_failpoint,
            ),
            OpenMode::ReadOnly => {
                let _ = io_failpoint;
                FileStorage::open_readonly_derived_with_lock(&path, key, salt, lock_wait)
            }
            OpenMode::Memory => unreachable!("memory mode constructs MemoryStorage inline"),
        };
        let _ = tx.send(result);
    });
    match rx.await {
        Ok(result) => result,
        Err(e) => Err(DerivedOpenError::Storage(StorageError::Internal(format!(
            "storage init failed: {e}"
        )))),
    }
}

/// MS21 Iter005 (T5-a/D12): in-memory view registry entry — the persisted
/// definition SQL plus the persisted column-name list (the explicit column
/// list, or the definition's output header when none was given). Loaded
/// from the catalog at open time; kept in sync by the CREATE/DROP VIEW
/// executors. Views are non-materialized: a `ViewMeta` is the whole
/// in-memory footprint (no data pages, no index trees).
#[derive(Debug, Clone)]
pub struct ViewMeta {
    pub sql: String,
    pub columns: Vec<String>,
}

/// MS62 T5：备份摘要——停写窗口内的逐基表行数取样（`backup_to` 返回值）。
/// 视图与系统表不参与（视图不进 catalog，系统表为读源虚拟注册）；CLI
/// 验证段按同名基表逐一比对消费。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupSummary {
    /// 基表名 → 窗口内行数（catalog 枚举收进 BTreeMap，输出序稳定）。
    pub table_rows: BTreeMap<String, u64>,
}

impl BackupSummary {
    /// 全部基表行数合计（CLI 汇总行消费）。
    pub fn total_rows(&self) -> u64 {
        self.table_rows.values().sum()
    }
}

/// MS70 T6：auto-commit 隐式事务语句级写闸门条目。闸门 guard 由数据库按
/// 隐式事务 id 持有；只有「事务终局清理完成」与「语句作用域结束」都满足
/// 才释放（调用方 future 取消只结束语句作用域，终局未完成时闸门保留）。
struct AutoCommitGateEntry {
    gates: Vec<AutoCommitWriteGate>,
    statement_alive: bool,
    terminal_done: bool,
}

/// MS70 T6：auto-commit 语句作用域租约——Drop 时标记语句结束；若终局已
/// 完成则取出并释放闸门，否则由终局回调在完成时释放。
pub(crate) struct StatementGateLease {
    map: Arc<Mutex<HashMap<u64, AutoCommitGateEntry>>>,
    tx_id: u64,
    /// MS70 T6 修复（F3）：跨库登记时主库的句柄放弃通知——语句在终局完成前
    /// 被取消时通知主库等待者触发回收（主库回收驱动关联库清理并释放主库闸门）。
    peer_notify: Option<Arc<tokio::sync::Notify>>,
}

impl Drop for StatementGateLease {
    fn drop(&mut self) {
        let (removed, notify) = {
            let mut map = self.map.lock().unwrap();
            match map.get_mut(&self.tx_id) {
                Some(entry) => {
                    entry.statement_alive = false;
                    if entry.terminal_done {
                        (map.remove(&self.tx_id), None)
                    } else {
                        (None, self.peer_notify.clone())
                    }
                }
                None => (None, None),
            }
        };
        drop(removed);
        if let Some(notify) = notify {
            notify.notify_one();
        }
    }
}

/// Database is the central coordinator that owns all major RTsql subsystems.
#[derive(Clone)]
pub struct Database {
    pub buffer_pool: Arc<BufferPool>,
    pub table_manager: Arc<TableManager>,
    pub transaction_manager: Arc<TransactionManager>,
    /// MS26 T1/D1：仅 `ReadWrite` 模式为 `Some`——只读会话不持有任何 WAL
    /// 句柄（零写入的结构性保证，`readonly-open-mode` R3）。
    pub wal_writer: Option<Arc<WalWriter>>,
    pub wal_buffer: Option<Arc<WALBuffer>>,
    pub plan_cache: Arc<PlanCache>,
    /// MS31 Iteration 002（T9）：schema 版本戳——与 plan cache 失效同源递增
    /// （`bump_schema_version` 单点）。预编译语句据此判定计划是否失效。
    ///
    /// 内存语义：open 时归零，不持久化、不进 WAL / catalog——预编译语句不
    /// 跨 open 存活。
    pub schema_version: Arc<AtomicU64>,
    /// MS26 T1/D1：同上，非 `ReadWrite` 模式为 `None`。
    pub checkpoint_manager: Option<Arc<CheckpointManager>>,
    /// MS09 Iter000 (D4): isolation level fixed at open time. MS69 makes the
    /// default `RepeatableRead` a real snapshot contract (explicit begin
    /// snapshot, auto-commit statement view, stale-write 40001/poisoning).
    pub isolation: IsolationLevel,
    /// MS21 Iter005 (T5-a/D12): persisted view definitions by name.
    pub views: Arc<RwLock<HashMap<String, ViewMeta>>>,
    /// MS26 T1/D1：打开模式（构造期一次定型，运行期不变）。
    mode: OpenMode,
    /// MS32 Iteration 003（design D4）：查询内存上限（字节）——语句入口取
    /// 快照构造语句级预算。`0` = 不限制（默认）。`Arc<AtomicU64>` 沿
    /// `schema_version` 先例（`AtomicU64` 不实现 `Clone`）；克隆共享不改
    /// 变快照语义——上限变更只影响之后开始的语句。
    query_memory_limit: Arc<AtomicU64>,
    /// MS33 Iter001（T2.1）：受控 I/O 失败开关单元——主库 `FileStorage` 与
    /// `WalWriter` 持同一单元，`arm_io_failure` 按型注入一次性失败。只读/
    /// 内存臂无写通道不接线；ATTACH 附加库持有各自独立单元，arm 不波及。
    io_failpoint: IoFailPointSlot,
    /// MS34 Iter000（T01）：被放弃的库属隐式事务登记表——登记项只表示
    /// 「持有它的语句 future 已被放弃」。
    ///
    /// 登记项的唯一来源是语句作用域守卫的 `Drop`（语句被放弃 → 守卫析构
    /// → 记入）；语句正常提交或中止成功后守卫显式解除，不产生登记项。
    /// 回收入口在下一个触发点（下一条隐式写语句、checkpoint、自动 checkpoint
    /// 判定）中止它。登记与摘除本身不做 I/O。
    implicit_transactions: Arc<Mutex<HashSet<u64>>>,
    /// T6（change ms60-cross-file-commit Iteration 001 / Cycle 000）：本会话
    /// 的未决组登记集合（A4——会话内内存集合，不落盘、不进位点）。组协议
    /// 原语（T7）在准备记录追加**之前**登记、终局记录持久**之后**注销；
    /// 未决组存在时 `checkpoint_under_session_gate` 整体跳过（R5/S8）。
    pending_group_ids: Arc<Mutex<HashSet<u64>>>,
    /// MS60 Iter003（T8）：显式事务的参与注册表——主逻辑事务 id → 参与成员
    /// 清单（附加库句柄 + 该库内自身的参与事务 id）。会话内内存（A13 同理：
    /// 不落盘、不跨会话），键以主库分配器的主事务 id 索引。登记点在语句执行
    /// 臂的写尝试面（A2：仅发起过写尝试的附加文件进组）；消费点在 T9 的
    /// `commit` / `rollback` 组分流。
    in_tx_participants: Arc<Mutex<HashMap<u64, Vec<InTxParticipant>>>>,
    /// MS60 Iter004（T11/D12/D13）：调用方操作注册表——操作名（小写归一）→
    /// 注册条目（arity + handler）。会话作用域内存面（A11 字面落点）：open 时
    /// 空、克隆句柄共享同一 `Arc`（同一次打开）、close 后实例弃 → 重开为新
    /// 实例空注册表；注册为纯内存插入——不写目录、无伴生文件、无 WAL 记录。
    /// `register_operation` 是唯一写入面；计划期经 `operations_snapshot` 取
    /// names+arity 快照，执行期经 `operation_handler` 取出。
    operations: Arc<Mutex<HashMap<String, RegisteredOperation>>>,
    /// change 2026-10-24-open-defect-batch-storage-ddl-legacy-evidence
    /// Iteration 003（T10）：本会话的数据库文件路径——内存会话为占位值
    /// `":memory:"`。测试支撑的注入点按路径限定（并行测试二进制互不抢对方
    /// 的注入点，先例 `src/storage/free_page_rebuild.rs`）。
    path: PathBuf,
    /// MS44 Iter000（T1）：诊断会话槽——`set_diagnostics` 下发配置，
    /// `diagnostic_summaries` 读回摘要；随 `Clone` 共享（同一会话）。
    /// 默认采集全关，不产生任何摘要。
    diagnostics: Arc<crate::diagnostics::Diagnostics>,
    /// 本会话的基表统计。克隆共享，关闭后再打开为空，不写目录或 WAL。
    pub(crate) session_stats: Arc<SessionStats>,
    /// MS62 T5：进程内写闸门——写形状语句在两叶入口取得、持至语句完成；
    /// `backup_to` 停写窗口以同一闸门先行（备份持锁期间写语句在入口等待、
    /// 不产生脏页，S5）。锁序全局唯一 `write_gate → session_gate`：语句
    /// 路径的 commit 侧与 `backup_to` 同序获取，无反向获取点。克隆共享
    /// 同一 `Arc`（`schema_version` 先例——同一次打开）。
    ///
    /// MS62 Iteration 004（T12-R4/design D15）：持有类别精化——原语
    /// `Mutex` → `RwLock`。MS69 Iteration 001（T4/D4）把 auto-commit 写语句
    /// 统一为独占类；MS69 Iteration 003（T9/D9）按写形状类别与隔离级别恢复
    /// 共享持有——默认 RR/RC 的 6 个 DML/CALL auto-commit 形状及显式事务、
    /// `backup_to` 停写窗口取独占 guard，RR/RC 的 9 个 DDL auto-commit 形状
    /// 取共享 guard（DDL 之间由既有按表窄化合同约束），Serializable 全部 15
    /// 个写形状仍取独占。tokio `RwLock` 写优先公平支撑备份窗口排序语义
    ///（S5/S6）。
    pub(crate) write_gate: Arc<tokio::sync::RwLock<()>>,
    /// MS62 T9（Iteration 002）：写闸门等待预算——打开时从 `lock_wait`
    /// 解析（`None` → `DEFAULT_LOCK_WAIT` 5000ms；`Some(0)` = 进程内即时
    /// 判定，不适用文件锁的 8ms 可见性下限）。open 一次定型，克隆共享
    /// 同值，运行期只读。经既有 `--busy-timeout` / `RTSQL_BUSY_TIMEOUT`
    /// 通道自动覆盖 CLI。
    lock_wait_budget: Duration,
    /// MS62 T9（Iteration 002）：显式事务写闸门持有注册表——事务 id →
    /// 持有的写闸门 guard。显式事务首个写形状语句取得并登记（持至事务
    /// 终结），`commit` / `rollback` 终结时取出释放（guard drop 语义）；
    /// 成功与失败路径同施（`commit_dispatch` / `rollback` 入口单点）。
    /// 会话内内存（`in_tx_participants` 同型：不落盘、不跨会话），克隆
    /// 句柄共享同一 `Arc`。附加库参与事务登记在该库自身实例的注册表
    /// （键 = 该库内参与事务 id），组路径释放遍历 roster 全员。
    in_tx_write_guards: Arc<Mutex<HashMap<u64, tokio::sync::OwnedRwLockWriteGuard<()>>>>,
    /// MS70 T6：auto-commit 隐式事务的语句级写闸门 guard（主库/附加目标或
    /// 路由携带），按隐式事务 id 登记并随终局清理释放——语句 future 取消
    /// 不再提前释放；失败/未决保留供重试/fail-stop。
    auto_commit_write_guards: Arc<Mutex<HashMap<u64, AutoCommitGateEntry>>>,
    /// MS70 T6 修复（F3）：路由到附加目标的 auto-commit 语句把主库闸门一并
    /// 登记在目标库终局表；主库在此记录关联库（弱引用，不延长其生命周期），
    /// 主库回收触发点同时驱动关联库自身回收，使寄存在目标库的主库闸门可
    /// 从主库常规触发点回收释放。
    reclaim_peers: Arc<Mutex<Vec<std::sync::Weak<Database>>>>,
    /// 打开时从页加密器复制的 32 字节。明文库和 `:memory:` 是 `None`。
    #[cfg(feature = "crypto")]
    encryption_key: Option<[u8; 32]>,
}

/// MS34 Iter000（T01）：库属隐式语句的作用域守卫。
///
/// 登记表语义是「调用方已放弃其语句的事务」——只有守卫析构（语句 future
/// 被放弃）才把 tx id 记入登记表；仍在并发执行中的语句不持有登记项，
/// 因此另一条语句的回收不会中止它。
///
/// 语句正常结束（提交或中止成功）时调用方显式 [`ImplicitTxGuard::disarm`]，
/// `Drop` 不记入；提交/中止失败时保持武装 → 登记项留下，由下一个触发点
/// 重试回收。
pub(crate) struct ImplicitTxGuard {
    registry: Arc<Mutex<HashSet<u64>>>,
    tx_id: u64,
    armed: bool,
}

impl ImplicitTxGuard {
    fn new(registry: Arc<Mutex<HashSet<u64>>>, tx_id: u64) -> Self {
        Self {
            registry,
            tx_id,
            armed: true,
        }
    }

    /// 语句正常结束（提交或中止成功）——解除守卫，`Drop` 不再记入登记表。
    pub(crate) fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for ImplicitTxGuard {
    fn drop(&mut self) {
        if self.armed {
            // 同步插入，无 I/O、不 spawn 任务——回收的时序保证仍由三个库
            // 自有触发点承担（design D2）。
            self.registry.lock().unwrap().insert(self.tx_id);
        }
    }
}

/// MS60 Iter003（T9）：多文件隐式事务守卫组合面——per-db
/// [`ImplicitTxGuard`] 的组合封装（Iteration 004 的 CALL 消费机制）：组合
/// 守卫析构（多文件语句 future 被放弃）时逐文件登记各自的 tx id，各文件
/// 下一个写触发点按既有回收路径（`reclaim_abandoned_implicit_transactions`
/// ）中止；多文件正常结束由调用方显式 [`MultiFileImplicitTxGuard::disarm`]。
/// 本轮仅单元测试消费（消费点在 Iteration 004）——非测试构建按
/// `table_stats_snapshot` 先例免 dead-code。
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct MultiFileImplicitTxGuard {
    guards: Vec<ImplicitTxGuard>,
}

#[cfg_attr(not(test), allow(dead_code))]
impl MultiFileImplicitTxGuard {
    /// 逐文件武装（每文件各自的 tx id——覆盖主库与全部参与文件）。
    pub(crate) fn arm(entries: Vec<(&Database, u64)>) -> Self {
        Self {
            guards: entries
                .into_iter()
                .map(|(db, tx_id)| db.implicit_tx_guard(tx_id))
                .collect(),
        }
    }

    /// 全部文件正常结束（提交或中止成功）——解除守卫，`Drop` 不再记入。
    pub(crate) fn disarm(&mut self) {
        for guard in &mut self.guards {
            guard.disarm();
        }
    }
}

/// MS60 Iter003（T8）：显式事务的一个参与成员——附加库句柄 + 该库内自身的
/// 参与事务 id。tx-id 空间按库独立（D10）：参与事务 id 只在其所属文件内
/// 使用，主库事务 id 不进入附加文件的任何记录或可见性判定。
#[derive(Clone)]
pub(crate) struct InTxParticipant {
    pub db: Arc<Database>,
    pub tx_id: u64,
}

/// MS60 Iter004（T11/D13）：一个调用方操作（MS60 Iteration 004，`operations`
/// R7/R9/D12/D13）——arity 与 async handler。`arity` 在计划期被 CALL 臂消费
/// （名字/arity 检查）；`handler` 在执行臂取出运行。
#[derive(Clone)]
pub struct RegisteredOperation {
    /// 期望实参个数（`CALL name(实参…)` 计划期校验）。
    pub arity: usize,
    /// 操作体——async、future Send（语句 future 的 Send 合同）。
    pub handler: OperationHandler,
}

/// MS60 Iter004（T11/D13）：操作体形态——语句执行臂构造
/// [`OperationContext`] 后调用 handler；future `Output = Result<(), SqlError>`
/// 且 `Send`（CALL 语句 future Send 合同）。
pub type OperationHandler = Arc<
    dyn Fn(
            OperationContext,
            Vec<Value>,
        ) -> Pin<Box<dyn Future<Output = std::result::Result<(), SqlError>> + Send>>
        + Send
        + Sync,
>;

/// MS60 Iter004（T12/D12/D13）：操作执行上下文——handler 的唯一工具集
///（A10 最小面：按当前快照读行、经引擎写路径写行）。字段全 owned/Arc
///（Send）；共享可变面（写行计数、参与守卫、参与登记去重）经 Arc 由执行
/// 臂与 handler 两侧共同持有：执行臂在 handler 返回后读计数、解除守卫；
/// CALL future 在 await 点被丢弃时两侧 Arc 一起析构 → 守卫 Drop 登记 →
/// 各文件下一触发点既有回收路径中止（R9 放弃回收沿既有机制）。
pub struct OperationContext {
    /// 主库句柄（auto-commit 臂 / 显式事务臂的 `database`）。
    pub(crate) database: Arc<Database>,
    /// 附加库别名快照（`CallNode.route_dbs`；未路由路径为 `None`——全部
    /// 按主库 flat 名解析）。
    pub(crate) route_dbs: Option<HashMap<String, Arc<Database>>>,
    /// 当前语句的主逻辑事务 id——auto-commit CALL = 语句隐式主 tx id
    ///（参与键，臂尾 `commit`/`rollback` 现状分流组提交/组回滚）；显式
    /// CALL = 会话事务 id（T8 现状通道）。
    pub(crate) main_tx_id: u64,
    /// 语句级查询内存预算（执行臂构造的同一实例）。
    pub(crate) budget: SharedBudget,
    /// 参与文件守卫容器（auto-commit 语境逐参与武装；守卫析构 → 该文件
    /// 隐式事务登记 → 下一触发点回收）。
    pub(crate) guards: Arc<Mutex<Vec<ImplicitTxGuard>>>,
    /// 已武装守卫的参与库（`Arc::ptr_eq` 去重——每文件一守卫）。
    pub(crate) armed_participants: Arc<Mutex<Vec<Arc<Database>>>>,
    /// 是否为参与事务武装守卫：auto-commit CALL 臂为 `true`（放弃回收沿
    /// 隐式事务机制）；显式事务臂为 `false`（会话事务拥有生命周期——与
    /// 两叶子 DML 臂无守卫同判，语句 future 丢弃不回收会话事务）。
    pub(crate) arm_participants: bool,
    /// 经引擎写路径成功写下的行数（`write_row` 每行 1，机械累加——CALL
    /// 完成标签 `AffectedRows` 的来源）。
    pub(crate) write_count: Arc<AtomicU64>,
}

/// MS60 Iter003（T9）/ MS70 T2（R5）：组提交收敛等待结果。决议已持久即
/// 终局：超时不改变提交结论，通过 `CommittedLocalPending` 暴露未收敛成员。
#[derive(Debug, Clone, PartialEq, Eq)]
enum GroupWaitOutcome {
    Resolved,
    TimedOut { unresolved_tx_ids: Vec<u64> },
}

/// 生产组等待窗口（既有 5 秒）。
const GROUP_WAIT_TIMEOUT: Duration = Duration::from_secs(5);

/// MS60 Iter003（T9）：组提交收敛等待——逐成员轮询其库活跃集至全部 tx id
/// 移出（有界；`wait_active_empty` 先例形态，锚点 = 既有活跃集可观察面，
/// 非专用协议字段或判定层）。超时返回 roster 顺序的未收敛 tx id。
#[cfg(test)]
async fn wait_group_members_resolved(roster: &[GroupMember], timeout: Duration) -> GroupWaitOutcome {
    wait_group_members_resolved_for_group(roster, None, timeout).await
}

/// 生产组提交等待：除活跃集收敛外，还要求主库该未决组登记已注销（ISS113：
/// 主库 pending 保留至全员本地终局，返回 `Committed` 前必须已注销）。
async fn wait_group_members_resolved_for_group(
    roster: &[GroupMember],
    group_id: Option<u64>,
    timeout: Duration,
) -> GroupWaitOutcome {
    let collect_unresolved = || async {
        let mut unresolved_tx_ids = Vec::new();
        for member in roster {
            if member
                .db
                .transaction_manager
                .active_transactions()
                .await
                .contains(&member.tx_id)
            {
                unresolved_tx_ids.push(member.tx_id);
            }
        }
        unresolved_tx_ids
    };
    let waited = tokio::time::timeout(timeout, async {
        loop {
            let mut all_out = true;
            for member in roster {
                if member
                    .db
                    .transaction_manager
                    .active_transactions()
                    .await
                    .contains(&member.tx_id)
                {
                    all_out = false;
                    break;
                }
            }
            let pending_cleared = group_id
                .map(|id| !roster[0].db.has_pending_group(id))
                .unwrap_or(true);
            if all_out && pending_cleared {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;
    match waited {
        Ok(()) => GroupWaitOutcome::Resolved,
        Err(_) => GroupWaitOutcome::TimedOut {
            unresolved_tx_ids: collect_unresolved().await,
        },
    }
}

/// MS68（T2/D7）：Serializable 组提交的写闸门延迟释放——roster 全员（主库
/// 首成员 + 参与库）在收敛等待 / 中止之后各释放自身注册表内的 guard。
fn release_group_write_gates(roster: &[GroupMember]) {
    for member in roster {
        // MS70 T6：只释放终局清理完成的成员；未收敛/失败/未知阶段保留闸门。
        if !member
            .db
            .transaction_manager
            .has_live_phase(member.tx_id)
        {
            member.db.release_terminal_write_gates(member.tx_id);
        }
    }
}

impl Database {
    pub async fn open(path: &Path) -> Result<Self> {
        Self::open_with_isolation(path, IsolationLevel::RepeatableRead).await
    }

    /// Open a database with an explicit isolation level (MS09 Iter000, D4).
    ///
    /// `RepeatableRead` is equivalent to [`Database::open`]: explicit
    /// transactions read their begin snapshot across scans, indexes and DML
    /// read paths, and a write based on a stale begin snapshot aborts with
    /// SQLSTATE `40001` and poisons the transaction (MS69). Under
    /// `ReadCommitted`, every statement constructs a statement view at
    /// statement start; under `Serializable`, explicit transactions read
    /// their begin snapshot with the global first-write epoch check (see
    /// [`Database::statement_snapshot`]).
    pub async fn open_with_isolation(path: &Path, isolation: IsolationLevel) -> Result<Self> {
        Self::open_with_key(path, isolation, None).await
    }

    /// Open a database with an optional encryption key (MS17 Iter000).
    ///
    /// `key` is `Some` for encrypted databases (or to create one from a
    /// zero-byte file); `None` opens or creates a plaintext database.
    /// Plaintext behavior is identical to [`Database::open_with_isolation`].
    pub async fn open_with_key(
        path: &Path,
        isolation: IsolationLevel,
        key: Option<&str>,
    ) -> Result<Self> {
        Self::open_internal(OpenMode::ReadWrite, path, isolation, key, None).await
    }

    /// MS28 T2：锁等待预算可配置的打开核心（`database-file-lock` R1 MODIFIED
    /// 的 lib 面通道）。`lock_wait` 为 advisory 锁等待预算——`None` → 默认
    /// 5000ms；`Some(0)` ＝ 仅 ~8ms 可见性下限窗口（MS28 前语义的显式表达）；
    /// 预算耗尽维持 `DatabaseLocked` 既有错误面。FileStorage 构造（锁等待 +
    /// 头校验 + KDF 均为阻塞段）在专用 `std::thread` 中执行，open future 在
    /// 等待期间让出、可被信号路径取消（design D5）。既有 open 家族委托
    /// `open_internal` 传 `None`。
    pub async fn open_with_lock_wait(
        path: &Path,
        isolation: IsolationLevel,
        key: Option<&str>,
        lock_wait: Option<Duration>,
    ) -> Result<Self> {
        Self::open_internal(OpenMode::ReadWrite, path, isolation, key, lock_wait).await
    }

    /// MS26 T1：只读打开（`readonly-open-mode` R1/R2）——advisory 共享锁，
    /// 多个只读会话可同时打开同一数据库，任一读写持有者的独占锁都排除
    /// 只读打开（冲突立即 `DatabaseLocked`，不等待）。文件必须已存在（不
    /// 创建），`.wal` 有未决记录时点名拒绝，不运行恢复、不写任何文件。
    /// 隔离级别固定为 `RepeatableRead`（冻结库上「最新已提交」恒定）。
    pub async fn open_readonly(path: &Path) -> Result<Self> {
        Self::open_readonly_with_key(path, None).await
    }

    /// MS26 T1：只读打开的加密库变体（`key` 为 `Some` 时按加密库解密读取，
    /// 错误密钥沿既有 `InvalidKey` 拒绝）。
    pub async fn open_readonly_with_key(path: &Path, key: Option<&str>) -> Result<Self> {
        Self::open_readonly_with_lock_wait(path, key, None).await
    }

    /// MS28 T3：只读打开的锁等待预算通道（`readonly-open-mode` R1 MODIFIED
    /// 共享锁同款等待）——预算语义与错误面同 `open_with_lock_wait` 逐字节
    /// 一致；既有 `open_readonly*` 委托本函数传 `None`。
    pub async fn open_readonly_with_lock_wait(
        path: &Path,
        key: Option<&str>,
        lock_wait: Option<Duration>,
    ) -> Result<Self> {
        Self::open_internal(
            OpenMode::ReadOnly,
            path,
            IsolationLevel::RepeatableRead,
            key,
            lock_wait,
        )
        .await
    }

    /// MS26 T3：`:memory:` 内存库（`in-memory-database` R1/R2）——全部页数据
    /// 由 `MemoryStorage` 承载，不创建也不触碰任何文件（`.db` / `.wal` /
    /// `.checkpoint` 均不产生），无恢复语义（进程退出即弃）。构造链按
    /// `OpenMode::Memory` 裁剪：WAL writer/buffer、恢复与 checkpoint manager
    /// 三段全部跳过，写路径经 `Option<Arc<WALBuffer>>` 天然降级，事务提交、
    /// 回滚还原与版本可见性全部由页与事务管理器承载。内存库可写
    /// （`is_readonly()` 为假）；隔离级别固定 `RepeatableRead`。
    ///
    /// `path` 占位值为 `":memory:"`——`Memory` 模式下不被任何构造步骤消费
    /// （WAL / 恢复 / checkpoint 路径均由 `mode == ReadWrite` 门控）。
    pub async fn open_in_memory() -> Result<Self> {
        Self::open_internal(
            OpenMode::Memory,
            Path::new(":memory:"),
            IsolationLevel::RepeatableRead,
            None,
            None,
        )
        .await
    }

    /// True when this session was opened read-only — the pipeline rejects
    /// every write plan shape in that mode (`readonly-open-mode` R4).
    /// `Memory` sessions are writable, so they report `false`.
    pub fn is_readonly(&self) -> bool {
        self.mode == OpenMode::ReadOnly
    }

    /// 本次打开装上的 32 字节派生密钥。明文库和内存库是 `None`。
    #[cfg(feature = "crypto")]
    pub(crate) fn encryption_key(&self) -> Option<[u8; 32]> {
        self.encryption_key
    }

    /// change 2026-10-24-open-defect-batch-storage-ddl-legacy-evidence
    /// Iteration 003（T10）：本会话的数据库文件路径（内存会话为 `":memory:"`）。
    ///
    /// 仅供测试支撑的注入点按路径限定使用（`executor::ddl_commit_window`）；
    /// 产品读写路径不经此字段。
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 各打开模式共用的构造链。`ReadWrite` 走既有全部步骤（存储 → 缓冲池
    /// → catalog → 视图 → 事务管理器 → WAL writer/buffer → 恢复 → 分配器
    /// 推进 → catalog root 上下文 → plan cache → checkpoint manager）；
    /// `ReadOnly` 裁剪 WAL / 恢复 / checkpoint 构造（写路径经
    /// `Option<Arc<WALBuffer>>` 天然降级，`readonly-open-mode` R3）；`Memory`
    /// 同样裁剪这三段并改用 `MemoryStorage`（`in-memory-database` R2——
    /// 新实例 `page_count() == 0` 使 catalog 走 bootstrap，视图注册表空载入）。
    async fn open_internal(
        mode: OpenMode,
        path: &Path,
        isolation: IsolationLevel,
        key: Option<&str>,
        lock_wait: Option<Duration>,
    ) -> Result<Self> {
        // MS33 Iter001（T2.1）：主库受控 I/O 失败开关单元——创建后分发同
        // 一单元给 FileStorage（ReadWrite）与 WalWriter；armed 前不改变任何
        // 写入行为。
        let io_failpoint: IoFailPointSlot = Arc::new(std::sync::Mutex::new(None));
        // 1. Initialize storage。密钥在收成 trait 对象之前取出，只读检查和
        // 读写 WAL 用的是打开主文件时派生的同一把。
        let file_storage = match mode {
            OpenMode::ReadWrite | OpenMode::ReadOnly => Some(
                construct_file_storage(mode, path, key, lock_wait, io_failpoint.clone()).await?,
            ),
            OpenMode::Memory => None,
        };
        Self::assemble(mode, path, isolation, file_storage, io_failpoint, lock_wait).await
    }

    /// 用已经派生的 32 字节和期望的盐做读写打开。不改公开口令签名。
    #[cfg(feature = "crypto")]
    pub(crate) async fn open_with_derived_key(
        path: &Path,
        isolation: IsolationLevel,
        key: [u8; 32],
        salt: [u8; 32],
        lock_wait: Option<Duration>,
    ) -> std::result::Result<Self, DerivedOpenError> {
        let io_failpoint: IoFailPointSlot = Arc::new(std::sync::Mutex::new(None));
        let storage = construct_file_storage_derived(
            OpenMode::ReadWrite,
            path,
            key,
            salt,
            lock_wait,
            io_failpoint.clone(),
        )
        .await?;
        Self::assemble(
            OpenMode::ReadWrite,
            path,
            isolation,
            Some(storage),
            io_failpoint,
            lock_wait,
        )
        .await
        .map_err(DerivedOpenError::Storage)
    }

    /// 用已经派生的 32 字节和期望的盐做只读打开。不接收 failpoint。
    #[cfg(feature = "crypto")]
    pub(crate) async fn open_readonly_with_derived_key(
        path: &Path,
        key: [u8; 32],
        salt: [u8; 32],
        lock_wait: Option<Duration>,
    ) -> std::result::Result<Self, DerivedOpenError> {
        let io_failpoint: IoFailPointSlot = Arc::new(std::sync::Mutex::new(None));
        let storage = construct_file_storage_derived(
            OpenMode::ReadOnly,
            path,
            key,
            salt,
            lock_wait,
            io_failpoint.clone(),
        )
        .await?;
        Self::assemble(
            OpenMode::ReadOnly,
            path,
            IsolationLevel::RepeatableRead,
            Some(storage),
            io_failpoint,
            lock_wait,
        )
        .await
        .map_err(DerivedOpenError::Storage)
    }

    async fn assemble(
        mode: OpenMode,
        path: &Path,
        isolation: IsolationLevel,
        file_storage: Option<FileStorage>,
        io_failpoint: IoFailPointSlot,
        // MS62 T9（Iteration 002）：打开家族全部构造臂同链穿线（`open_internal`
        // 与两个 crypto 派生臂）——`None` → `DEFAULT_LOCK_WAIT`。
        lock_wait: Option<Duration>,
    ) -> Result<Self> {
        #[cfg(feature = "crypto")]
        let wal_cipher = file_storage.as_ref().and_then(FileStorage::page_cipher);
        #[cfg(feature = "crypto")]
        let encryption_key = wal_cipher.as_ref().map(|cipher| cipher.key_bytes());
        // 恢复会移走 `wal_cipher`。checkpoint 用的是同一把密钥的这份 clone，
        // 不重新派生。只读打开不构造管理器。
        #[cfg(feature = "crypto")]
        let checkpoint_cipher = wal_cipher.clone();
        // MS62 T2/T3：打开期配对校验——只读臂在 `assert_no_pending_wal` 之前、
        // 读写臂在 `WalWriter::open` 之前执行；两臂共享同一校验。`:memory:`
        // 无文件存储天然不进入；v1 库锚为 `None` 直接放行。
        if let Some(storage) = file_storage.as_ref() {
            #[cfg(feature = "crypto")]
            validate_wal_pair(path, storage, wal_cipher.clone())?;
            #[cfg(not(feature = "crypto"))]
            validate_wal_pair(path, storage)?;
        }
        // MS62 T1/T2：v2 配对锚（头盐）。`None` = v1 库——不写身份帧、
        // 不做配对校验。
        let pair_anchor = file_storage.as_ref().and_then(FileStorage::pair_anchor);
        if mode == OpenMode::ReadOnly {
            let storage = file_storage
                .as_ref()
                .expect("readonly open has a file storage");
            #[cfg(feature = "crypto")]
            assert_no_pending_wal(path, storage, wal_cipher.clone()).await?;
            #[cfg(not(feature = "crypto"))]
            assert_no_pending_wal(path, storage).await?;
        }
        let storage: Arc<dyn AsyncStorage> = match file_storage {
            Some(storage) => Arc::new(storage),
            None => Arc::new(MemoryStorage::new()),
        };
        let buffer_pool = Arc::new(BufferPool::new(100, storage.clone())?);
        // MS07-T01: TableManager is async + takes storage. It bootstraps
        // or opens the catalog, then `open_or_init` rebuilds the in-memory
        // cache from the catalog for an existing file.
        let table_manager = TableManager::new(buffer_pool.clone(), storage).await?;
        table_manager.open_or_init().await?;

        // MS65 Iter002（T10/R11）：持久视图注册表的加载点移到**恢复之后**——
        // 恢复收敛（Step 1.5b）会改写引用旧名的视图行 `view_sql`（catalog 面）；
        // 加载点在恢复前会持有旧文本快照（注册表陈旧 = 重开后视图查询失败）。
        // 同一单次扫描、更晚读点——扫描内容之外的打开行为零变化。
        let transaction_manager = Arc::new(TransactionManager::new());

        // ISS110（design D8）：只读打开不运行恢复，须在配对校验、未决 WAL
        // 检查与 catalog 加载之后自行从站点/活基表数据页版本头建立分配器
        // 水位；错钥、未决 WAL、外来/陈旧站点的既有错误优先级均先于此。
        if mode == OpenMode::ReadOnly {
            let site_path = path.with_extension("checkpoint");
            #[cfg(feature = "crypto")]
            let site =
                crate::wal::read_site_file_anchored_with_cipher(&site_path, wal_cipher.clone())
                    .map_err(|e| StorageError::WalError(e.to_string()))?;
            #[cfg(not(feature = "crypto"))]
            let site = crate::wal::read_site_file_anchored(&site_path)
                .map_err(|e| StorageError::WalError(e.to_string()))?;
            let mut observed = site
                .and_then(|anchored| anchored.site.tx_watermark)
                .unwrap_or(0);
            if observed == 0 {
                observed = table_manager.max_data_page_tx_id().await?;
            }
            transaction_manager.advance_past(observed);
        }

        // 2. Initialize WAL（只读模式不持有 WAL 句柄——R3 零写入）
        let (wal_writer, wal_buffer) = if mode == OpenMode::ReadWrite {
            #[cfg(feature = "crypto")]
            let opened = WalWriter::open_with_io_failpoint_and_cipher(
                path,
                io_failpoint.clone(),
                wal_cipher.clone(),
                pair_anchor,
            );
            #[cfg(not(feature = "crypto"))]
            let opened = WalWriter::open_with_io_failpoint(path, io_failpoint.clone(), pair_anchor);
            let wal_writer = Arc::new(
                opened.map_err(|e| crate::storage::StorageError::WalError(e.to_string()))?,
            );

            // 2b. Initialize WAL buffer with Group Commit
            let wal_buffer = Arc::new(WALBuffer::new(wal_writer.clone(), 100, 100));
            wal_buffer.start_flush_loop();

            // 2c. Connect WAL buffer to TransactionManager
            transaction_manager.set_wal_buffer(wal_buffer.clone()).await;
            (Some(wal_writer), Some(wal_buffer))
        } else {
            (None, None)
        };

        // 3. Full recovery: Redo committed + cleanup uncommitted（只读不运行）
        // T2（change 2026-10-04-external-review-gaps D2）：恢复会话收敛标志
        // 提升到本作用域——打开时 WAL 曾含事务记录的会话（含零 redo 形态）
        // 的 close()/checkpoint() SHALL 执行完整 checkpoint 截断 WAL。
        let mut pending_wal_at_open = false;
        if mode == OpenMode::ReadWrite {
            // MS62 T4：v2 打开（配对锚生效）时恢复段 WAL 帧读取错误附路径与
            // 「残缺/损坏」语义；v1 打开传 false 保持基点文案。
            #[cfg(feature = "crypto")]
            let recovery_result = RecoveryManager::full_recover_for_open(
                path,
                buffer_pool.clone(),
                table_manager.clone(),
                wal_cipher,
                pair_anchor.is_some(),
            )
            .await
            .map_err(|e| crate::storage::StorageError::WalError(e.to_string()))?;
            #[cfg(not(feature = "crypto"))]
            let recovery_result = RecoveryManager::full_recover_for_open(
                path,
                buffer_pool.clone(),
                table_manager.clone(),
                pair_anchor.is_some(),
            )
            .await
            .map_err(|e| crate::storage::StorageError::WalError(e.to_string()))?;
            pending_wal_at_open = recovery_result.wal_had_tx_records;

            // MS09 Iter000 001-replan (D10/T6-R3): advance the tx id allocator
            // past every id observed in recovery so ids are never reused after a
            // restart — the next allocation is strictly greater than the max
            // committed/aborted/uncommitted id. This is also the soundness
            // premise of the Read Committed high-water mark ("every id ≤ the
            // allocator's current value is committed, aborted, or active").
            //
            // MS17-T02 Iter002 (D8): a checkpointed restart loses the WAL id
            // history (a clean close leaves no Begin/Commit frames), so the
            // observed max alone would reset the allocator to zero. The
            // checkpoint site carries the allocator watermark captured right
            // after the LSN; advancing past the max of both keeps the premise
            // sound on every restart path.
            let wal_observed_max = recovery_result
                .committed_tx_ids
                .iter()
                .chain(recovery_result.aborted_tx_ids.iter())
                .chain(recovery_result.uncommitted_tx_ids.iter())
                .max()
                .copied()
                .unwrap_or(0);
            let site_watermark = recovery_result.checkpoint_tx_watermark.unwrap_or(0);
            let mut observed = std::cmp::max(wal_observed_max, site_watermark);
            // ISS110（design D8）：无站点/无 WAL 的副本与 legacy 样本等缺水位
            // 形态，站点/WAL 观测为 0 时回退扫描活基表数据页版本头。
            if observed == 0 {
                observed = table_manager.max_data_page_tx_id().await?;
            }
            transaction_manager.advance_past(observed);

            // R-T0b-R5: attach catalog root-sync contexts only AFTER recovery —
            // replay-time root changes must not be persisted (the recovery load
            // point stays fixed across re-recoveries).
            table_manager.attach_index_catalog_contexts().await;

            // MS35（`free-page-lifecycle` R2）：恢复之后按持久目录重建本次
            // 打开的可分配页集合——恢复会重建索引树并分配新页（页数上界必须
            // 在重建时重取），且恢复期换根会让内存根与目录登记根不同（两棵
            // 树的页都算活页）。重建只读既有页，不写任何数据文件字节。
            //
            // 失败安全（R3）：任一次遍历出错 ⇒ 整次重建放弃（不注入任何页），
            // 打开仍成功，既有表照常可读。
            if let Err(e) = table_manager.rebuild_free_page_set(path).await {
                eprintln!("[free-page-rebuild] rebuild abandoned: {}", e);
            }
        }

        // 4. Initialize plan cache
        let plan_cache = Arc::new(PlanCache::new());

        // MS21 Iter005 (T5-a/D12): load the persisted view registry —
        // kind=View catalog rows plus their column-name rows (schema order
        // = persisted `column_index` order, same hardening as
        // `open_or_init`; `open_or_init` itself skips view rows).
        // MS65 Iter002（T10/R11）：加载点在恢复之后（见上方 open_or_init 后
        // 的注释）——收敛改写后的视图文本随本扫描进入注册表。
        let mut views = HashMap::new();
        for row in table_manager.catalog().scan_tables().await? {
            if row.kind != CatalogKind::View {
                continue;
            }
            let mut cols = table_manager
                .catalog()
                .scan_columns(&row.table_name)
                .await?;
            cols.sort_by_key(|c| c.column_index);
            views.insert(
                row.table_name.clone(),
                ViewMeta {
                    sql: row.view_sql.unwrap_or_default(),
                    columns: cols.into_iter().map(|c| c.column_name).collect(),
                },
            );
        }
        let views = Arc::new(RwLock::new(views));

        // 5. Initialize checkpoint manager (MS07-T05)（只读模式为 None——R3）
        let checkpoint_manager = if mode == OpenMode::ReadWrite {
            let wal_writer = wal_writer
                .clone()
                .expect("ReadWrite mode holds a WAL writer");
            #[cfg(feature = "crypto")]
            let manager = CheckpointManager::new_with_cipher(
                path,
                wal_writer,
                buffer_pool.clone(),
                pending_wal_at_open,
                checkpoint_cipher,
                pair_anchor,
            );
            #[cfg(not(feature = "crypto"))]
            let manager = CheckpointManager::new(
                path,
                wal_writer,
                buffer_pool.clone(),
                pending_wal_at_open,
                pair_anchor,
            );
            Some(Arc::new(manager))
        } else {
            None
        };

        Ok(Self {
            buffer_pool,
            table_manager,
            transaction_manager,
            wal_writer,
            wal_buffer,
            plan_cache,
            schema_version: Arc::new(AtomicU64::new(0)),
            checkpoint_manager,
            isolation,
            views,
            mode,
            query_memory_limit: Arc::new(AtomicU64::new(0)),
            io_failpoint,
            implicit_transactions: Arc::new(Mutex::new(HashSet::new())),
            pending_group_ids: Arc::new(Mutex::new(HashSet::new())),
            in_tx_participants: Arc::new(Mutex::new(HashMap::new())),
            operations: Arc::new(Mutex::new(HashMap::new())),
            path: path.to_path_buf(),
            diagnostics: Arc::new(crate::diagnostics::Diagnostics::new()),
            session_stats: Arc::new(SessionStats::default()),
            write_gate: Arc::new(tokio::sync::RwLock::new(())),
            lock_wait_budget: lock_wait.unwrap_or(crate::storage::DEFAULT_LOCK_WAIT),
            in_tx_write_guards: Arc::new(Mutex::new(HashMap::new())),
            auto_commit_write_guards: Arc::new(Mutex::new(HashMap::new())),
            reclaim_peers: Arc::new(Mutex::new(Vec::new())),
            #[cfg(feature = "crypto")]
            encryption_key,
        })
    }

    /// 本会话已保存的基表统计。库外不提供读取口。
    ///
    /// 本轮只有箱内测试读取它，非测试构建里因此看起来未被调用。
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn table_stats_snapshot(&self) -> BTreeMap<String, Vec<ColumnStat>> {
        self.session_stats.snapshot()
    }

    /// Statement-start snapshot for the current isolation level (MS09
    /// Iter000, D4; statement view per 001-replan D10; default RR begin
    /// snapshot per MS69 D1).
    ///
    /// `RepeatableRead` and `Serializable`: an explicit transaction reads its
    /// begin snapshot (the ledger entry `TransactionManager::begin` records),
    /// so reads stay repeatable and self writes stay visible through
    /// `is_visible_self`; auto-commit statements take a statement view.
    /// `ReadCommitted` returns a statement view: the visibility high-water
    /// mark is the allocator's current value (every transaction committed
    /// before this statement has an id ≤ it; auto-commit reads need no WAL
    /// BeginTxn), and `reader_tx_id` carries only self identity — the
    /// explicit transaction's id inside one, otherwise 0 (an auto-commit
    /// statement owns no in-flight versions, and id 0 is the aborted marker
    /// so `is_visible_self` never matches a real version).
    pub(crate) async fn statement_snapshot(&self, reader_tx_id: Option<u64>) -> Option<Snapshot> {
        match self.isolation {
            IsolationLevel::RepeatableRead | IsolationLevel::Serializable => match reader_tx_id {
                Some(tx_id) => self.transaction_manager.tx_snapshot(tx_id).await,
                None => Some(self.statement_view(None).await),
            },
            IsolationLevel::ReadCommitted => Some(self.statement_view(reader_tx_id).await),
        }
    }

    /// 语句视图（MS09 Iter000 001-replan D10）：高水位取分配器当前值，
    /// `reader_tx_id` 只承载自身身份（显式事务 id；auto-commit 语句为 0）。
    async fn statement_view(&self, reader_tx_id: Option<u64>) -> Snapshot {
        let active = self.transaction_manager.active_transactions().await;
        Snapshot::statement_view(
            self.transaction_manager.current_tx_id(),
            reader_tx_id.unwrap_or(0),
            active,
        )
    }

    pub async fn create_table(
        &self,
        name: &str,
        columns: Vec<(String, ColumnType)>,
        pk: &str,
    ) -> Result<()> {
        self.table_manager.create_table(name, columns, pk).await
    }

    pub async fn get_table(&self, name: &str) -> Result<Arc<TableMeta>> {
        self.table_manager.get_table(name).await
    }

    /// MS31-T01：库公共执行入口——返回类型化结果。
    ///
    /// 查询语句返回原生 `Value` 行与逐列元数据（列名 + 类型），DML 语句返回
    /// 受影响行数；语句错误经 `Err` 携带消息与 SQLSTATE 分类（与既有协议
    /// 错误面渲染同源）。核心层不依赖网络协议词表——协议面由协议模块的
    /// `to_response` 在边界转换。
    pub async fn execute_sql(&self, sql: &str) -> std::result::Result<SqlOutcome, SqlError> {
        crate::pipeline::execute(self, sql).await
    }

    /// MS31 Iteration 001（T7）：参数化执行入口——`sql` 内的裸 `?` 按 SQL 文本
    /// 序绑定 `params` 中的原生值。
    ///
    /// 参数值以原生 `Value` 传入（无字符串解析、无 SQL 文本拼接）：类型门 /
    /// NOT NULL / 键列门与字面量语句同源。参数个数与语句内占位符个数不符时
    /// 在计划前拒绝（点名「期望 N 实际 M」）。参数化语句不读写 plan cache
    /// （cache key 只含 SQL 文本，不含参数值）。
    pub async fn execute_with_params(
        &self,
        sql: &str,
        params: &[Value],
    ) -> std::result::Result<SqlOutcome, SqlError> {
        crate::pipeline::execute_with_params(self, sql, params).await
    }

    /// 打开查询行游标。非行语句在副作用之前拒绝。
    pub async fn open_rows(&self, sql: &str) -> std::result::Result<RowCursor, SqlError> {
        crate::pipeline::open_rows(self, sql, &[], None).await
    }

    /// 带参打开查询行游标。参数错误文本与 [`Database::execute_with_params`] 相同。
    pub async fn open_rows_with_params(
        &self,
        sql: &str,
        params: &[Value],
    ) -> std::result::Result<RowCursor, SqlError> {
        crate::pipeline::open_rows(self, sql, params, None).await
    }

    /// 在调用方事务内打开查询行游标。丢弃游标不提交也不回滚该事务。
    pub async fn open_rows_in_tx(
        &self,
        sql: &str,
        tx: &Transaction,
    ) -> std::result::Result<RowCursor, SqlError> {
        if let Err(e) = self.transaction_manager.validate_handle(tx).await {
            return Err(SqlError {
                message: e.to_string(),
                sqlstate: e.sqlstate().map(str::to_string),
            });
        }
        crate::pipeline::open_rows(self, sql, &[], Some(tx.id())).await
    }

    /// 在调用方事务内带参打开查询行游标。
    pub async fn open_rows_in_tx_with_params(
        &self,
        sql: &str,
        params: &[Value],
        tx: &Transaction,
    ) -> std::result::Result<RowCursor, SqlError> {
        if let Err(e) = self.transaction_manager.validate_handle(tx).await {
            return Err(SqlError {
                message: e.to_string(),
                sqlstate: e.sqlstate().map(str::to_string),
            });
        }
        crate::pipeline::open_rows(self, sql, params, Some(tx.id())).await
    }

    /// Begin a new explicit transaction (MS07-T04).
    ///
    /// Returns an owned handle; pass it to [`Database::execute_in_tx`] for
    /// every statement that belongs to the transaction, then terminate the
    /// transaction with [`Database::commit`] or [`Database::rollback`].
    /// Statements issued through [`Database::execute_sql`] keep their
    /// implicit auto-commit behavior and do not interact with this handle.
    pub async fn begin(&self) -> Result<Transaction> {
        // MS70 T1（ISS90）：WAL 粘性失败（fail-stop）后 `begin` 拒绝。
        self.ensure_wal_writable()?;
        // MS70 T4：回收触发点——被放弃的事务先清理再开新事务。
        self.reclaim_abandoned_implicit_transactions().await?;
        Ok(self.transaction_manager.begin().await)
    }

    /// MS70 T1（ISS90）：WAL 粘性失败查询——写语句入口、`begin`、`commit`
    /// 与 checkpoint/close/backup 检查并返回明确错误。
    pub(crate) fn ensure_wal_writable(&self) -> Result<()> {
        if let Some(wal) = &self.wal_buffer {
            if let Some(error) = wal.fatal_error() {
                return Err(StorageError::WalError(error.to_string()));
            }
        }
        Ok(())
    }

    /// MS70 T1（ISS90）：解析事务版本涉及的表的元数据（本地中止清理/提交
    /// 失败收尾）。
    pub(crate) async fn resolve_tx_tables(&self, tx_id: u64) -> HashMap<String, Arc<TableMeta>> {
        let mut tables = HashMap::new();
        for name in self
            .transaction_manager
            .tx_version_tables(tx_id)
            .await
            .keys()
        {
            if let Ok(meta) = self.table_manager.get_table(name).await {
                tables.insert(name.clone(), meta);
            }
        }
        tables
    }

    /// MS70 T5：统一取消安全单文件提交入口（单文件/CTAS/ALTER TABLE 共用）。
    /// MS70 T6：终局任务在阶段清理完成时通过回调释放持有至终局的写闸门
    /// （取消调用方 future 不丢释放；未决/fail-stop 阶段保留闸门）。
    pub(crate) async fn commit_tx_terminal(
        &self,
        tx: Transaction,
        tables: HashMap<String, Arc<TableMeta>>,
    ) -> Result<()> {
        let releaser = self.clone();
        let release: Arc<dyn Fn(u64) + Send + Sync> = Arc::new(move |tx_id| {
            releaser.release_terminal_write_gates(tx_id);
        });
        self.transaction_manager
            .commit_terminal_owned(
                tx,
                self.buffer_pool.clone(),
                Arc::new(tables),
                Some(release),
            )
            .await
    }

    /// Commit an explicit transaction, making all of its writes durable and
    /// visible (WAL commit record + version marking).
    ///
    /// MS26 T5：提交成功后到达水位检查（`wal-auto-checkpoint` R1）——累计
    /// 追加字节达阈值且无其他活跃事务时，同步执行一次完整 checkpoint。
    /// 顺序不可颠倒：事务提交（WAL fsync + 版本标 committed + 出活跃集）
    /// 恒先于水位检查，checkpoint 失败不回滚已提交事务（R4）。
    ///
    /// MS60 Iter003（T9）：参与注册表非空时走两阶段组提交路径（主库自身为
    /// roster 首成员）+ 收敛等待；空时既有单文件路径逐字节不变。
    pub async fn commit(&self, tx: Transaction) -> Result<CommitOutcome> {
        // MS70 T4：句柄归属/活动校验先于任何副作用（包括回收）。
        if let Err(e) = self.transaction_manager.validate_handle(&tx).await {
            return Err(e);
        }
        // MS70 T4：回收触发点——在提交前清理被放弃事务（回收失败则当前事务
        // 随 Drop 登记 abandoned，等待下次重试）。
        self.reclaim_abandoned_implicit_transactions().await?;
        // MS44 Iter001（T2）：任务内阶段绑定存在时，把 `commit` 记为当前最内
        // 阶段的子阶段（隐式 DML 提交时最内阶段是 `execute`，阶段归属 Wal）；
        // 无绑定的任务（显式 COMMIT 的 session/CLI 调用、checkpoint 触发点）
        // 为 no-op，不创建根、不产生摘要。
        //
        // MS44 Iter002（T3）：`commit` 开为 open 阶段——提交等待（Lock /
        // Queue / Io / Schedule）归属该阶段；闭合后的结构与 Iteration 001
        // 等价（`commit` 仍是 `execute` 的子阶段）。组路径的阶段归属同点
        // （阶段归属非实质）。
        let commit_start = crate::diagnostics::stage_instant();
        if commit_start.is_some() {
            crate::diagnostics::open_stage(crate::diagnostics::Module::Wal, "commit");
        }
        let outcome = self.commit_dispatch(tx).await;
        if let Some(start) = commit_start {
            crate::diagnostics::close_stage("commit", start.elapsed());
        }
        outcome
    }

    /// 提交分流（MS60 Iter003，T9）：注册表取出（清册点）非空 → 组提交路径；
    /// 空 → 既有单文件路径逐字节不变（`transaction_manager.commit` +
    /// `maybe_auto_checkpoint` 顺序合同原样）。
    ///
    /// MS62 Iteration 002（T9）：终结释放单点——取出清册后先释放主库与
    /// 全员写闸门 guard（若有），再进入提交路径（含既有 session_gate
    /// 等待）——锁序 `write_gate → session_gate` 保持唯一；成功与失败
    /// 路径同施（释放先于任何可失败操作）。无守卫事务（只读显式事务）
    /// 查找即空、零行为差异。
    async fn commit_dispatch(&self, tx: Transaction) -> Result<CommitOutcome> {
        let tx_id = tx.id();
        // MS68（T2/R4）/ MS69（T2/D3）：毒化的 RR 与 Serializable 事务的
        // COMMIT 不写提交记录——走既有回滚路径整笔收尾（主库 + 参与清单，
        // 含写闸门终态后释放），提交面返回 40001 分类。
        if matches!(
            self.isolation,
            IsolationLevel::RepeatableRead | IsolationLevel::Serializable
        ) && self.transaction_manager.is_poisoned(tx_id).await
        {
            return match self.rollback(tx).await {
                Ok(()) => Err(StorageError::SerializationFailure(format!(
                    "transaction {tx_id} was aborted by a serialization conflict"
                ))),
                Err(e) => Err(e),
            };
        }
        let participants = self.take_in_tx_participants(tx_id);
        if participants.is_empty() {
            // MS69（T2/D3）：单文件提交的写闸门在可见性更新（版本提交标记 /
            // 移出活跃集 / epoch 递增）完成之后释放；未知/本地最终化失败
            // 保持闸门不释放（fail-stop）。
            let tables = self.resolve_tx_tables(tx_id).await;
            let outcome = self.commit_tx_terminal(tx, tables).await;
            return match outcome {
                Ok(()) => {
                    self.maybe_auto_checkpoint().await?;
                    Ok(CommitOutcome::Committed)
                }
                Err(e) => Err(e),
            };
        }
        self.commit_with_participants(tx, participants).await
    }

    /// 组提交路径（MS60 Iter003，T9）：两阶段沿用 T7 原语（决议前段 / 决议 /
    /// 分离提交段——决议已持久即终局）；`Ok` 后收敛等待 roster 全员出各自库
    /// 活跃集（有界轮询，超时不改变提交结论——RC 下同会话立即 SELECT 的可见
    /// 性正确性依赖 `commit_mark_versions` 收敛），随后 `maybe_auto_checkpoint`
    /// 照常。`commit_group` 返回 Err（准备 / 决议失败——决议前段，未终局）→
    /// 清册已由取出完成 + 尽力中止 roster 全员（已中止成员容忍——
    /// `abort_member` 的 `let _ =` 容错）→ 原错误返回。
    async fn commit_with_participants(
        &self,
        mut tx: Transaction,
        participants: Vec<InTxParticipant>,
    ) -> Result<CommitOutcome> {
        let primary = GroupMember {
            db: Arc::new(self.clone()),
            tx_id: tx.id(),
        };
        // MS70 T5：组事务句柄在进入组协议前解除 Drop 登记——决议前取消由
        // `PreparePhaseGuard` unwind 全员收尾；决议后取消由已标记终局保护的
        // 分离提交任务完成，句柄 Drop 不得把已提交成员登记为 abandoned。
        tx.disarm();
        let members: Vec<GroupMember> = participants
            .into_iter()
            .map(|participant| GroupMember {
                db: participant.db,
                tx_id: participant.tx_id,
            })
            .collect();
        let coordinator = GroupCoordinator::new();
        let mut roster = Vec::with_capacity(members.len() + 1);
        roster.push(primary.clone());
        roster.extend(members.iter().cloned());
        match coordinator.commit_group(primary, members).await {
            Ok(group_id) => {
                let outcome =
                    match wait_group_members_resolved_for_group(&roster, Some(group_id), GROUP_WAIT_TIMEOUT)
                        .await
                    {
                        GroupWaitOutcome::Resolved => CommitOutcome::Committed,
                        GroupWaitOutcome::TimedOut { unresolved_tx_ids } => {
                            CommitOutcome::CommittedLocalPending { unresolved_tx_ids }
                        }
                    };
                // MS68（T2/D7）/ MS69（T2/D3）：roster 全员写闸门在成员收敛
                //（版本标记/活跃集移除完成）之后释放，覆盖所有隔离级别。
                release_group_write_gates(&roster);
                self.maybe_auto_checkpoint().await?;
                Ok(outcome)
            }
            Err(e) => {
                if let GroupCommitError::DecisionOutcomeUnknown { tx_id, .. } = &e {
                    // MS70 T2：决议写盘结果未知——不得 unwind/中止成员，保留
                    // 未决组登记与写闸门；成员进入不可判定 fail-stop，返回
                    // CommitOutcomeUnknown 由恢复判定终局。
                    for member in &roster {
                        member
                            .db
                            .transaction_manager
                            .mark_indeterminate(member.tx_id)
                            .await;
                    }
                    return Err(StorageError::CommitOutcomeUnknown {
                        tx_id: *tx_id,
                        detail: e.to_string(),
                    });
                }
                for member in &roster {
                    abort_member(member).await;
                }
                // MS69（T2/D3）：组提交确定失败路径在 roster 中止之后释放全员。
                release_group_write_gates(&roster);
                Err(StorageError::ExecutionError(e.to_string()))
            }
        }
    }

    /// MS34 Iter000（T01）：为本条库属隐式语句创建作用域守卫。
    ///
    /// 语句正常结束（提交或中止成功）时调用方显式解除；语句 future 被放弃
    /// 时守卫随 future 析构 → tx id 记入登记表 → 下一个回收触发点按既有
    /// 中止路径回收它。仍在并发执行中的语句不产生登记项，因此同一句柄上
    /// 另一条语句的回收不会中止它。
    pub(crate) fn implicit_tx_guard(&self, tx_id: u64) -> ImplicitTxGuard {
        ImplicitTxGuard::new(self.implicit_transactions.clone(), tx_id)
    }

    /// MS34 Iter000（T01）：回收被放弃的库属隐式事务。
    ///
    /// 登记项只表示「持有它的语句 future 已被放弃」——仍在执行中的语句不在
    /// 登记表内，回收不会碰它。回收走既有中止路径（写 `AbortTxn`、墓碑化
    /// 未提交版本、还原索引条目、移出活跃集、清版本条目）。表已不存在（被
    /// 放弃之后被 DROP）时先摘掉该事务在这些表上的版本条目——表的数据与
    /// 索引已随 DROP 释放，没有可还原的东西，摘条目让中止能进行到底。
    ///
    /// 中止本身失败（I/O 错误）时保留登记项，由下一个触发点重试；错误点名
    /// 返回给触发方（下一次写语句 / checkpoint）。
    pub(crate) async fn reclaim_abandoned_implicit_transactions(&self) -> Result<()> {
        let result = self.reclaim_own_abandoned().await;
        self.reclaim_peer_abandoned().await;
        result
    }

    /// ISS113 已持锁回收（checkpoint/backup 持本库 `session_gate`）：本库被
    /// 放弃事务用已持锁 abort 变体清理；参与库事务不能在持本库锁时取参与库
    /// `session_gate`，收集为延迟清单由调用方在释放本库锁后清理。关联库回收
    ///（peer）同样不得在持本库锁时进行，由调用方解锁后驱动。
    async fn reclaim_own_abandoned_locked(&self) -> (Result<()>, Vec<InTxParticipant>) {
        let mut pending: Vec<u64> = {
            let mut registry = self.implicit_transactions.lock().unwrap();
            registry.drain().collect()
        };
        for tx_id in self.transaction_manager.take_abandoned() {
            if !pending.contains(&tx_id) {
                pending.push(tx_id);
            }
        }
        pending.sort_unstable();
        if pending.is_empty() {
            return (Ok(()), Vec::new());
        }
        let mut failed: Vec<u64> = Vec::new();
        let mut first_error: Option<StorageError> = None;
        let mut deferred: Vec<InTxParticipant> = Vec::new();
        for tx_id in pending {
            match self.reclaim_implicit_tx_locked(tx_id).await {
                Ok(participants) => deferred.extend(participants),
                Err(e) => {
                    failed.push(tx_id);
                    if first_error.is_none() {
                        first_error = Some(e);
                    }
                }
            }
        }
        if !failed.is_empty() {
            self.transaction_manager.requeue_abandoned(&failed);
        }
        let result = match first_error {
            Some(e) => Err(e),
            None => Ok(()),
        };
        (result, deferred)
    }

    /// 已持锁上下文下的单个被放弃事务回收：只中止本库事务（`abort_by_id_locked`），
    /// 并在成功后取出参与库清单返回给调用方延迟清理。
    async fn reclaim_implicit_tx_locked(&self, tx_id: u64) -> Result<Vec<InTxParticipant>> {
        if self.transaction_manager.is_indeterminate(tx_id).await
            || self.transaction_manager.is_committed_pending(tx_id).await
            || !self.transaction_manager.is_active_transaction(tx_id).await
        {
            return Ok(Vec::new());
        }
        let version_tables = self.transaction_manager.tx_version_tables(tx_id).await;
        let mut tables: HashMap<String, Arc<TableMeta>> = HashMap::new();
        let mut dropped_tables: Vec<String> = Vec::new();
        for name in version_tables.keys() {
            match self.table_manager.get_table(name).await {
                Ok(meta) => {
                    tables.insert(name.clone(), meta);
                }
                Err(_) => dropped_tables.push(name.clone()),
            }
        }
        if !dropped_tables.is_empty() {
            self.transaction_manager
                .discard_tx_version_tables(tx_id, &dropped_tables)
                .await;
        }
        let outcome = self
            .transaction_manager
            .abort_by_id_locked(tx_id, &self.buffer_pool, &tables)
            .await;
        if !self.transaction_manager.has_live_phase(tx_id) {
            let participants = self.take_in_tx_participants(tx_id);
            self.release_terminal_write_gates(tx_id);
            return Ok(participants);
        }
        outcome.map_err(|e| {
            StorageError::ExecutionError(format!(
                "abandoned implicit transaction {} reclaim failed: {}",
                tx_id, e
            ))
        })?;
        Ok(Vec::new())
    }

    /// 解锁后清理延迟的参与库事务：逐个取得参与库自身 `session_gate`（不再
    /// 持有本库 `session_gate`）；失败时登记到参与库自身可重试回收，成功后
    /// 释放参与库终局写闸门。
    async fn reclaim_deferred_participants(&self, participants: Vec<InTxParticipant>) -> Result<()> {
        let mut first_error: Option<StorageError> = None;
        for participant in participants {
            if participant
                .db
                .transaction_manager
                .is_active_transaction(participant.tx_id)
                .await
            {
                let tables = participant.db.resolve_tx_tables(participant.tx_id).await;
                if let Err(e) = participant
                    .db
                    .transaction_manager
                    .abort_by_id(participant.tx_id, &participant.db.buffer_pool, &tables)
                    .await
                {
                    if participant
                        .db
                        .transaction_manager
                        .is_active_transaction(participant.tx_id)
                        .await
                    {
                        participant
                            .db
                            .transaction_manager
                            .register_abandoned(participant.tx_id);
                        if first_error.is_none() {
                            first_error = Some(e);
                        }
                        continue;
                    }
                }
            }
            if !participant
                .db
                .transaction_manager
                .has_live_phase(participant.tx_id)
            {
                participant
                    .db
                    .release_terminal_write_gates(participant.tx_id);
            }
        }
        match first_error {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// MS70 T6 修复（F3）：登记路由语句的关联库（按实例去重；弱引用不延长
    /// 附加库句柄生命周期）。
    pub(crate) fn register_reclaim_peer(&self, peer: &Arc<Database>) {
        let mut peers = self.reclaim_peers.lock().unwrap();
        let incoming = Arc::downgrade(peer);
        if peers.iter().any(|existing| existing.ptr_eq(&incoming)) {
            return;
        }
        peers.push(incoming);
    }

    /// 驱动关联库的自身回收（不递归其关联库，避免循环）；失败由关联库内部
    /// 重新入册，主库不代理其错误面（闸门保留由后续触发点重试）。
    async fn reclaim_peer_abandoned(&self) {
        let peers: Vec<Arc<Database>> = {
            let mut peers = self.reclaim_peers.lock().unwrap();
            let mut live = Vec::with_capacity(peers.len());
            let mut upgraded = Vec::with_capacity(peers.len());
            for weak in peers.iter() {
                if let Some(db) = weak.upgrade() {
                    live.push(weak.clone());
                    upgraded.push(db);
                }
            }
            *peers = live;
            upgraded
        };
        for peer in peers {
            let _ = peer.reclaim_own_abandoned().await;
        }
    }

    async fn reclaim_own_abandoned(&self) -> Result<()> {
        let mut pending: Vec<u64> = {
            let mut registry = self.implicit_transactions.lock().unwrap();
            registry.drain().collect()
        };
        // MS70 T4：显式句柄 Drop 登记（含多文件主事务）同样在此回收。
        for tx_id in self.transaction_manager.take_abandoned() {
            if !pending.contains(&tx_id) {
                pending.push(tx_id);
            }
        }
        pending.sort_unstable();
        if pending.is_empty() {
            return Ok(());
        }
        let mut failed: Vec<u64> = Vec::new();
        let mut first_error: Option<StorageError> = None;
        for tx_id in pending {
            if let Err(e) = self.reclaim_implicit_tx(tx_id).await {
                failed.push(tx_id);
                if first_error.is_none() {
                    first_error = Some(e);
                }
            }
        }
        if !failed.is_empty() {
            self.transaction_manager.requeue_abandoned(&failed);
        }
        match first_error {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// 回收被放弃主事务登记的参与事务（MS70 T4/T6）：逐参与库走既有中止
    /// 路径；失败成员保留在参与注册表与写闸门供下一次重试；清理成功的成员
    /// 才释放闸门。
    async fn reclaim_in_tx_participants(&self, tx_id: u64) -> Result<()> {
        let participants = self.take_in_tx_participants(tx_id);
        if participants.is_empty() {
            return Ok(());
        }
        let mut first_error: Option<StorageError> = None;
        for participant in participants {
            if participant
                .db
                .transaction_manager
                .is_active_transaction(participant.tx_id)
                .await
            {
                let tables = participant.db.resolve_tx_tables(participant.tx_id).await;
                if let Err(e) = participant
                    .db
                    .transaction_manager
                    .abort_by_id(participant.tx_id, &participant.db.buffer_pool, &tables)
                    .await
                {
                    if participant
                        .db
                        .transaction_manager
                        .is_active_transaction(participant.tx_id)
                        .await
                    {
                        self.register_in_tx_participant(
                            tx_id,
                            participant.db.clone(),
                            participant.tx_id,
                        );
                        if first_error.is_none() {
                            first_error = Some(e);
                        }
                        continue;
                    }
                }
            }
            if !participant
                .db
                .transaction_manager
                .has_live_phase(participant.tx_id)
            {
                participant
                    .db
                    .release_terminal_write_gates(participant.tx_id);
            }
        }
        match first_error {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// 单个被放弃事务的回收（MS34 Iter000，T01；MS70 T4 扩至显式/参与）。
    async fn reclaim_implicit_tx(&self, tx_id: u64) -> Result<()> {
        // MS70 T1/T4：只有 Active 阶段可回收；终态、提交中或未知/本地未决
        // 状态一律跳过（登记项作为残留摘掉，不写 WAL、不碰版本）。
        if self.transaction_manager.is_indeterminate(tx_id).await
            || self.transaction_manager.is_committed_pending(tx_id).await
            || !self.transaction_manager.is_active_transaction(tx_id).await
        {
            return Ok(());
        }
        // MS70 T4：主事务若登记了参与库事务，先回收参与者/参与登记。
        self.reclaim_in_tx_participants(tx_id).await?;
        // 解析该事务触及的表（与 `Database::rollback` 同源）。
        let version_tables = self.transaction_manager.tx_version_tables(tx_id).await;
        let mut tables: HashMap<String, Arc<TableMeta>> = HashMap::new();
        let mut dropped_tables: Vec<String> = Vec::new();
        for name in version_tables.keys() {
            match self.table_manager.get_table(name).await {
                Ok(meta) => {
                    tables.insert(name.clone(), meta);
                }
                Err(_) => dropped_tables.push(name.clone()),
            }
        }
        // 表已不存在：先摘掉这些表上的版本条目，让中止能进行到底。
        if !dropped_tables.is_empty() {
            self.transaction_manager
                .discard_tx_version_tables(tx_id, &dropped_tables)
                .await;
        }
        let outcome = self
            .transaction_manager
            .abort_by_id(tx_id, &self.buffer_pool, &tables)
            .await;
        // MS70 T6：回收成功（阶段已清除）才释放写闸门；中止清理失败保留
        // 活动/版本与闸门，登记项由调用方重新入册供下一次触发点重试。
        if !self.transaction_manager.has_live_phase(tx_id) {
            self.release_terminal_write_gates(tx_id);
            return Ok(());
        }
        outcome.map_err(|e| {
            StorageError::ExecutionError(format!(
                "abandoned implicit transaction {} reclaim failed: {}",
                tx_id, e
            ))
        })
    }

    /// 提交边界字节水位检查（MS26 T5，`wal-auto-checkpoint` R1/R3/R4）。
    ///
    /// 触发条件（四项合取）：本会话持有 WAL 通道（`ReadWrite`）∧ 阈值非 0
    /// （`0` 禁用）∧ 累计追加字节达阈值 ∧ 无其他活跃事务（`R3` 顺延）。
    /// 计数器为内存原子量，不引入每语句 `metadata()` 调用。
    ///
    /// 单一判定点：[`Database::commit`] 与 CTAS 隐式提交的第二段共用本方法，
    /// pipeline 站点零复制（契约 Invariants「水位逻辑单点」）。
    ///
    /// 错误语义：触发后的 checkpoint 失败以点名 `checkpoint failed` 的错误
    /// 返回给触发该边界的语句；此时事务早已提交，已提交数据不受影响
    /// （`R4`），后续提交边界自然重试（字节计数未归零）。
    pub async fn maybe_auto_checkpoint(&self) -> Result<()> {
        // MS34 Iter000（T01）：回收先于活跃集判定——被放弃的事务留在活跃集
        // 里会让 R3 顺延条件永远为真（自动 checkpoint 无限顺延、WAL 不再被
        // 截断）。
        self.reclaim_abandoned_implicit_transactions().await?;
        // MS70 T2：未决组存在时自动 checkpoint 按既有顺延语义返回 Ok——
        // 不执行九步、不截断 WAL、不把已提交事务变错。
        if self.has_pending_groups() {
            return Ok(());
        }
        // 只读 / 内存会话结构性无 WAL 通道（R3 零写入），直接返回。
        let Some(writer) = &self.wal_writer else {
            return Ok(());
        };
        let threshold = writer.checkpoint_bytes_threshold();
        if threshold == 0 || writer.bytes_appended() < threshold {
            return Ok(());
        }
        // R3 顺延：其他活跃事务存在时等下一个无活跃事务的提交边界
        // （本事务已由 `commit` 移出活跃集，无需排除自身）。
        if !self
            .transaction_manager
            .active_transactions()
            .await
            .is_empty()
        {
            return Ok(());
        }
        match self.checkpoint().await {
            Ok(()) => Ok(()),
            Err(StorageError::PendingTransactionGroups { .. }) => Ok(()),
            Err(e) => Err(crate::storage::StorageError::WalError(format!(
                "checkpoint failed after commit: {e}"
            ))),
        }
    }

    /// 设置 WAL 字节水位阈值（MS26 T5，`wal-auto-checkpoint` R2）——打开后
    /// 下发，`0` 禁用自动 checkpoint。只读 / 内存会话无 WAL 通道，为 no-op。
    pub fn set_checkpoint_bytes_threshold(&self, bytes: u64) {
        if let Some(writer) = &self.wal_writer {
            writer.set_checkpoint_bytes_threshold(bytes);
        }
    }

    /// 设置查询内存上限（MS32 Iteration 003，design D4，`query-memory-budget`
    /// R1）——`0`（默认）不限制。语句入口取快照构造语句级预算，故只影响
    /// 之后开始的语句；语句结束后计数丢弃，不跨语句。
    pub fn set_query_memory_limit(&self, bytes: u64) {
        self.query_memory_limit.store(bytes, Ordering::SeqCst);
    }

    /// 语句入口的上限快照读取（pipeline 预算构造点消费）。
    pub(crate) fn query_memory_limit(&self) -> u64 {
        self.query_memory_limit.load(Ordering::SeqCst)
    }

    /// MS44 Iter000（T1）：下发诊断配置（只影响之后形成的摘要；采集全关
    /// 时不产生摘要）。
    pub fn set_diagnostics(&self, config: crate::diagnostics::DiagnosticsConfig) {
        self.diagnostics.configure(config);
    }

    /// MS44 Iter000（T1）：读回本会话已记录的诊断摘要（快照副本）。
    pub fn diagnostic_summaries(&self) -> Vec<crate::diagnostics::Summary> {
        self.diagnostics.summaries()
    }

    /// MS44 Iter001（T2）：诊断会话（pipeline 语句入口开根与渲染出口用）。
    pub(crate) fn diagnostics_session(&self) -> &Arc<crate::diagnostics::Diagnostics> {
        &self.diagnostics
    }

    /// MS44 Iter001（T2）：会话采集是否打开——`execute_with_params` 的绑定
    /// 判定；采集全关时整条语句零诊断成本。
    pub(crate) fn diagnostics_collecting(&self) -> bool {
        self.diagnostics.collecting()
    }

    /// Roll back an explicit transaction: every version the transaction
    /// recorded is cleaned up per table (index restored to the previous
    /// version or deleted, aborted versions tombstoned).
    ///
    /// MS60 Iter003（T9）：参与注册表非空时逐参与文件复用既有中止路径
    /// （`abort_member`：本地 `AbortTxn` + 版本还原 + 出活跃集），不写
    /// `GroupDecision(abort)`（R2 机制文：恢复分类直接判中止）；主库既有
    /// 中止路径原样收尾。CLI 三退出路径经 `tx_session.rollback(db)` 单点
    /// 漏斗全覆盖（`src/cli/**` 零改动）。
    pub async fn rollback(&self, tx: Transaction) -> Result<()> {
        // MS70 T4：句柄归属/活动校验先于任何副作用（包括回收）。
        if let Err(e) = self.transaction_manager.validate_handle(&tx).await {
            return Err(e);
        }
        // MS70 T4：回收触发点。
        self.reclaim_abandoned_implicit_transactions().await?;
        let tx_id = tx.id();
        // 组回滚：参与文件逐个走既有中止路径（清册由取出完成）。中止次序
        // 参与者先、主库后——主库 abort 是既有尾部，错误面不变。
        let participants = self.take_in_tx_participants(tx_id);
        for participant in &participants {
            abort_member(&GroupMember {
                db: participant.db.clone(),
                tx_id: participant.tx_id,
            })
            .await;
        }
        // Resolve the TableMeta of every table this transaction touched so
        // abort can roll back index entries across all of them. A table that
        // can no longer be resolved (e.g. dropped afterwards) surfaces as an
        // explicit error from `abort` instead of a silent skip.
        let mut tables = HashMap::new();
        for name in self
            .transaction_manager
            .tx_version_tables(tx_id)
            .await
            .keys()
        {
            if let Ok(meta) = self.table_manager.get_table(name).await {
                tables.insert(name.clone(), meta);
            }
        }
        let outcome = self
            .transaction_manager
            .abort(tx, &self.buffer_pool, &tables)
            .await;
        // MS70 T6：主库闸门只在事务终局清理完成（阶段已清除）后释放；
        // 参与者由 abort_member 按同一规则释放。中止/清理失败保留闸门供重试。
        if !self.transaction_manager.has_live_phase(tx_id) {
            self.release_terminal_write_gates(tx_id);
        }
        outcome
    }

    /// Execute one SQL statement inside an existing explicit transaction
    /// (MS07-T04).
    ///
    /// DML statements reuse `tx.id()` and skip the implicit
    /// begin/commit/abort wrapping of [`Database::execute_sql`]; SELECT and
    /// DDL behave as in the implicit path (visibility semantics unchanged).
    /// A failed statement returns an error result without terminating the
    /// transaction.
    ///
    /// MS31-T01：返回类型化结果（`Ok(SqlOutcome)`）/ 类型化错误
    /// （`Err(SqlError)`）——形态与 [`Database::execute_sql`] 一致。
    pub async fn execute_in_tx(
        &self,
        sql: &str,
        tx: &Transaction,
    ) -> std::result::Result<SqlOutcome, SqlError> {
        if let Err(e) = self.transaction_manager.validate_handle(tx).await {
            return Err(SqlError {
                message: e.to_string(),
                sqlstate: e.sqlstate().map(str::to_string),
            });
        }
        crate::pipeline::execute_in_tx(self, sql, tx.id()).await
    }

    /// MS31 Iteration 001（T7）：显式事务内的参数化执行入口——语义与
    /// [`Database::execute_with_params`] 一致，DML 消费调用方事务的 `tx_id`
    /// （事务语义与既有 `execute_in_tx` 相同）。
    pub async fn execute_in_tx_with_params(
        &self,
        sql: &str,
        params: &[Value],
        tx: &Transaction,
    ) -> std::result::Result<SqlOutcome, SqlError> {
        if let Err(e) = self.transaction_manager.validate_handle(tx).await {
            return Err(SqlError {
                message: e.to_string(),
                sqlstate: e.sqlstate().map(str::to_string),
            });
        }
        crate::pipeline::execute_in_tx_with_params(self, sql, params, tx.id()).await
    }

    /// MS31 Iteration 002（T10）：预编译语句——prepare 一次、多次带参执行。
    ///
    /// prepare 期完成 parse、单语句检查、占位符编号与计划构建（计划**不写
    /// plan cache**——预编译语句自持计划），并快照 schema 版本戳。执行期
    /// 版本戳不匹配则透明 re-plan（完整重跑 parse + 编号 + 计划），结果与
    /// 直接执行一致。
    ///
    /// 语句面与 [`Database::execute_sql`] 一致：单语句、多语句拒绝、解析与
    /// 计划错误面同源。
    pub async fn prepare(&self, sql: &str) -> std::result::Result<PreparedStatement, SqlError> {
        // 版本戳取**构建计划之前**的读数（保守）：读数早于计划所见的 schema
        // 时最多多一次 re-plan；读数晚于计划所见的 schema 会漏判失效。
        let version_before_plan = self.schema_version();
        let (plan, param_count) = crate::pipeline::plan_prepared(self, sql).await?;
        Ok(PreparedStatement {
            db: self.clone(),
            sql: sql.to_string(),
            state: std::sync::Mutex::new(PreparedState {
                plan,
                param_count,
                schema_version: version_before_plan,
            }),
            exec_gate: tokio::sync::Mutex::new(()),
        })
    }

    /// Get plan cache size (for testing)
    pub fn plan_cache_len(&self) -> usize {
        self.plan_cache.len()
    }

    /// MS31 Iteration 002（T9）：当前 schema 版本戳。
    ///
    /// 与 plan cache 失效同源递增——每次 schema 变更（DDL / CTAS）执行后
    /// 由 `pipeline::bump_schema_version` 单点递增一次。预编译语句持版本
    /// 快照，执行时与本值比对判定计划是否失效。
    pub fn schema_version(&self) -> u64 {
        self.schema_version.load(Ordering::SeqCst)
    }

    /// Flush all dirty buffer-pool pages and the WAL to disk, then record a
    /// checkpoint site and physically truncate the WAL (MS07-T05).
    ///
    /// MS07-T01: callers that drop the `Database` and immediately re-open
    /// the file must call `close()` first, otherwise the in-memory
    /// catalog pages (or any other dirty pages) never reach the on-disk
    /// file and the re-opened database sees an empty schema.
    ///
    /// MS07-T05: close() now performs a full checkpoint — dirty pages are
    /// flushed, the checkpoint site is written and the WAL is rewritten
    /// truncated, so the next open replays (almost) nothing.
    ///
    /// MS18-T01: the checkpoint is skipped entirely when there is nothing
    /// pending — no WAL record appended since the last checkpoint and no
    /// dirty buffer-pool page (a read-only session on an already
    /// checkpoint-clean database). Such a session has nothing to persist, so
    /// the site and WAL are left byte for byte untouched. Pending work of
    /// any kind — DML records, DDL dirty pages, crash-recovery replayed
    /// pages — still takes the full checkpoint path.
    ///
    /// MS26 T1: a read-only session holds no checkpoint manager at all
    /// (`readonly-open-mode` R3) — `close()` is a structural no-op there, not
    /// a zero-work skip that happens to match.
    ///
    /// Read-write `close` runs the same pre-flush and nine-step sequence as
    /// [`Database::checkpoint`], then stops the flush loop. It does not call
    /// the public `checkpoint()` method, so the loop is not resumed.
    ///
    /// File-lock contract (MS70 T9 / ISS94, design D7): `close()` does not
    /// release the advisory file lock. The lock is held by the open storage
    /// handle (`Arc<File>`), which every clone of this `Database` shares, and
    /// is released only when the last `Database` handle (clones included) is
    /// dropped or the process exits. To release the lock, drop every clone
    /// and handle or exit the process; `close(&self)` itself only runs the
    /// checkpoint and WAL shutdown described above.
    pub async fn close(&self) -> Result<()> {
        let checkpoint_result = self.checkpoint_under_session_gate().await;
        let shutdown_result = match &self.wal_buffer {
            Some(wal) => wal.shutdown().await.map_err(StorageError::from),
            None => Ok(()),
        };
        match (checkpoint_result, shutdown_result) {
            (Ok(()), Ok(())) => Ok(()),
            (Err(e), Ok(())) => Err(e),
            (Ok(()), Err(e)) => Err(e),
            (Err(checkpoint), Err(shutdown)) => Err(StorageError::CloseFailed {
                checkpoint: checkpoint.to_string(),
                shutdown: shutdown.to_string(),
            }),
        }
    }

    /// T2（change 2026-10-04-external-review-gaps D2）：打开时 WAL 是否曾含
    /// 事务记录（任一非 Checkpoint 记录）。CLI checkpoint 命令的零工作取样
    /// 消费该标志——恢复后状态（零 redo 形态）下取样谓词为真但 checkpoint
    /// 实际执行，消息 SHALL 报告实际执行而非 "no pending work"。
    /// 只读/内存形态无 checkpoint 管理器 → `false`（不参与判定）。
    pub fn wal_pending_at_open(&self) -> bool {
        self.checkpoint_manager
            .as_ref()
            .map(|m| m.pending_wal_at_open())
            .unwrap_or(false)
    }

    /// Run a checkpoint: flush dirty pages, write the checkpoint site and
    /// rewrite-truncate the WAL so the file stays bounded (MS07-T05).
    ///
    /// MS17-T02 Iter002 (D8): the site carries the tx id allocator watermark,
    /// read inside `CheckpointManager::checkpoint` right after the WAL LSN
    /// capture, so a restart after WAL truncation still advances the
    /// allocator past every pre-restart id (Read Committed high-water
    /// soundness).
    ///
    /// MS26 T1: non-read-write sessions own no checkpoint manager and take
    /// the zero-write path without touching the WAL, the site file, or the
    /// buffer pool (`readonly-open-mode` R3).
    ///
    /// Read-write `checkpoint` pauses the flush loop for the nine steps, then
    /// resumes it. A nine-step error still resumes the loop before the
    /// original error is returned.
    pub async fn checkpoint(&self) -> Result<()> {
        // 调用方丢掉本 future 时，九步可能已经暂停循环且走不到下面的恢复。
        // 守卫在 Drop 时把恢复排上运行时，避免循环停在暂停上。
        let mut resume_on_drop = self.wal_buffer.clone().map(ResumeOnDrop::arm);
        let result = self.checkpoint_under_session_gate().await;
        if let Some(guard) = resume_on_drop.as_mut() {
            guard.wal.resume_after_checkpoint().await;
            guard.disarm();
        }
        result
    }

    /// Shared prefix of public `checkpoint` and `close`.
    ///
    /// A session with no checkpoint manager returns immediately and does not
    /// take the session gate. Otherwise the gate is held across reclaim,
    /// narrowing publication, the pre-flush, and the nine steps. Reclaim or
    /// publication errors return before the loop is paused. The caller
    /// resumes or shuts the loop down after this function returns, including
    /// when the nine steps fail.
    async fn checkpoint_under_session_gate(&self) -> Result<()> {
        let Some(manager) = &self.checkpoint_manager else {
            // MS70 T4：无 checkpoint manager（内存/只读）也在此触发回收。
            return self.reclaim_abandoned_implicit_transactions().await;
        };
        let wal = self.wal_buffer.clone();
        let (result, deferred): (Result<()>, Vec<InTxParticipant>) = {
            let _session = match &wal {
                Some(wal) => Some(wal.session_gate().lock().await),
                None => None,
            };
            #[cfg(test)]
            if let Some(wal) = &wal {
                crate::transaction::commit_window::pause_after_session_gate(wal.wal_path()).await;
            }
            // MS34 Iter000（T01）：回收先于 checkpoint——被放弃事务的未提交页不
            // 应随 checkpoint 落盘（WAL 证据随截断消失后无从判断其归属）。本
            // 点覆盖 `close()`、显式 checkpoint 命令与自动 checkpoint。
            // ISS113：已持 session_gate，本库事务用已持锁 abort 变体；参与库
            // 不能在持本库锁时取参与库 session_gate，延迟到解锁后清理。
            let (reclaim_result, deferred) = self.reclaim_own_abandoned_locked().await;
            let result = match reclaim_result {
                Err(e) => Err(e),
                Ok(()) => {
                    async {
                        // change 2026-10-25-ms37-defect-ledger-closure
                        // Iteration 006 / Cycle 000（T6 / M5）：**先发布「已提交但未发布」的
                        // 窄化意图**，再让 checkpoint 截断 WAL——未发布的窄化意图随截断会
                        // **永久丢失**（崩溃重开将无法发布该窄化 ⇒ 目录旧列数 + 数据面窄行
                        // ⇒ 按位置错读，ISS25）。
                        //
                        // 发布失败 ⇒ 不截断（返回错误）⇒ 意图仍在 WAL 中。循环此时尚未暂停。
                        self.table_manager.publish_committed_narrowings().await?;
                        // MS65 Iter002（T10/R11）：**先收敛「已提交未收敛确认」的改名意图**，
                        // 再让 checkpoint 截断 WAL——未收敛的意图随截断会**永久丢失**（崩溃
                        // 重开无法收敛 ⇒ 改名持久性破口）。收敛幂等：目录已新名 = 零写确认。
                        // 发布失败 ⇒ 不截断（返回错误）⇒ 意图仍在 WAL 中。
                        self.table_manager.publish_committed_renames().await?;
                        // T6（change ms60-cross-file-commit Iteration 001 / Cycle 000）/ MS70 T2：
                        // 未决组存在 → 显式 checkpoint/close 返回 `PendingTransactionGroups`
                        //（不截断 WAL/位点，准备/决议记录物理保留）；自动 checkpoint 消费端
                        //（`maybe_auto_checkpoint`）按顺延语义返回 Ok。集合空 → 既有行为。
                        if self.has_pending_groups() {
                            return Err(StorageError::PendingTransactionGroups {
                                group_ids: self.pending_group_ids_snapshot(),
                            });
                        }
                        // MS70 T1（ISS90）：提交结果未知/已持久但本地最终化失败的事务
                        // 阻止 checkpoint 截断 WAL（恢复回填/重判现场保留）。
                        if self.transaction_manager.has_unresolved_commit_states().await {
                            return Err(StorageError::ExecutionError(
                                "checkpoint refused: unresolved commit outcome or local finalization pending"
                                    .to_string(),
                            ));
                        }
                        if let Some(wal) = &wal {
                            // MS70 T1/T2：WAL 粘性失败在 checkpoint 前/刷盘后拒绝，不截断
                            // WAL 掩盖失败。
                            if let Some(error) = wal.fatal_error() {
                                return Err(StorageError::WalError(error.to_string()));
                            }
                            wal.quiesce_for_checkpoint().await;
                            if let Some(error) = wal.fatal_error() {
                                return Err(StorageError::WalError(error.to_string()));
                            }
                        }
                        manager
                            .checkpoint(|| self.transaction_manager.current_tx_id())
                            .await
                            .map(|_captured_lsn| ())
                            .map_err(|e| crate::storage::StorageError::WalError(e.to_string()))
                    }
                    .await
                }
            };
            (result, deferred)
        };
        // session_gate 已释放：此时才能清理延迟的参与库事务（取各参与库自身
        // session_gate）与驱动关联库回收（不跨库嵌套持锁）。
        let deferred_result = self.reclaim_deferred_participants(deferred).await;
        self.reclaim_peer_abandoned().await;
        result?;
        deferred_result
    }

    /// MS66 Iteration 004（T16/A6）：库模式导出入口——`sql` 与 `rtsql dump`
    /// 标准输出逐字节一致（catalog 表序、视图不进、CREATE + INSERT 逐条各带
    /// 行尾换行）；断链告警随返回值交付（`warnings`，按表序），库入口本身
    /// 不产生 I/O 副作用。实现下沉核心模块（`dump_restore`，不受 `cli`
    /// feature 门控），CLI 子命令转调同一实现（R13）。`SqlError` 仅作错误
    /// 通道：错误文案与 CLI stderr 同形同源，`sqlstate` 不作承诺（现状 dump
    /// 错误无分类）。
    pub async fn dump_sql(&self) -> std::result::Result<crate::dump_restore::DumpOutput, SqlError> {
        crate::dump_restore::dump_sql_output(self).await
    }

    /// MS66 Iteration 004（T17/A9）：库模式导入入口——按 CLI restore 语义
    /// 恢复空库：空库前置（基表任一行即非空，视图不计）→ 整段解析（失败零
    /// 执行）→ 逐条 plan/execute auto-commit（首个失败即停，此前语句保持已
    /// 提交）。错误面（A9）：非空目标 message 与 CLI 文案同一构造
    /// （path 取 db 自身 `path()`）、解析失败单层 `Parse error:` 前缀、第 k
    /// 条失败 `statement k of n failed ...`（auto-commit 语境注记）；
    /// `sqlstate` 携带失败语句的分类——execute 失败转发既有
    /// `SqlError.sqlstate`（Some/None 如实），plan 失败无分类 → `None`。
    /// 实现下沉核心模块，CLI 子命令转调同一实现（R13）。
    pub async fn restore_sql(&self, sql_text: &str) -> std::result::Result<(), SqlError> {
        if let Err(failure) = crate::dump_restore::ensure_restore_empty(self).await {
            return Err(failure.into_sql_error());
        }
        crate::dump_restore::restore_replay(self, sql_text)
            .await
            .map_err(crate::dump_restore::RestoreFailure::into_sql_error)
    }

    /// MS62 T5：停写备份——停写窗口（写闸门 + 会话闸门 + quiesce）内产出
    /// 单一 `.db` 完整字节副本并返回窗口内逐基表行数取样（[`BackupSummary`]）。
    ///
    /// 序：守卫（任何一步零文件副作用）→ 取 `write_gate` → 取 `session_gate`
    /// → 回收 → 窄化发布 → 未决组复判 → `quiesce_for_checkpoint` → 九步
    /// （含零工作早退——两种路径的 `.db` 拷贝同样完整）→ `tokio::fs::copy`
    /// 字节级拷贝（副本 = 头 + 页单一 `.db`，无伴生依赖；v1 库副本为 v1）
    /// → 窗口内逐表行数取样 → `resume_after_checkpoint` → 释放两把闸门。
    ///
    /// 窗口组合只消费既有原语，不改九步内部与位点契约；quiesce 之后的任何
    /// 错误路径先 resume 再返回；备份 future 被丢弃时 [`ResumeOnDrop`] 覆盖
    /// 恢复（S4，与 `checkpoint` 同一守卫）。锁序全局唯一
    /// `write_gate → session_gate`：窗口内已在执行中的 auto-commit DML 先
    /// 完成提交、backup 排其后（S6，语句路径 commit 侧同序获取，无死锁）。
    /// 守卫错误经既有 [`StorageError`] 面点名返回（不新增 SQLSTATE 类别）。
    pub async fn backup_to(&self, dest: &Path) -> Result<BackupSummary> {
        // 守卫：零覆盖、零部分产物、零文件副作用（S9/S10）。
        if self.is_readonly() {
            return Err(StorageError::ExecutionError(format!(
                "backup requires a read-write session: {}",
                self.path.display()
            )));
        }
        if self.mode == OpenMode::Memory {
            return Err(StorageError::ExecutionError(
                "backup is not available for :memory: sessions (no database file)".to_string(),
            ));
        }
        if self.has_pending_groups() {
            return Err(StorageError::ExecutionError(format!(
                "backup refused: cross-file transaction groups are pending: {}",
                self.path.display()
            )));
        }
        if dest.exists() {
            return Err(StorageError::ExecutionError(format!(
                "backup destination already exists: {}",
                dest.display()
            )));
        }
        // 守卫已排除只读/内存（两者均无 manager/WAL buffer）；防御臂保持
        // 总返回面完整，不引入 panic。
        let Some(manager) = self.checkpoint_manager.clone() else {
            return Err(StorageError::ExecutionError(format!(
                "backup requires a read-write session: {}",
                self.path.display()
            )));
        };
        let Some(wal) = self.wal_buffer.clone() else {
            return Err(StorageError::ExecutionError(format!(
                "backup requires a read-write session: {}",
                self.path.display()
            )));
        };

        // 停写窗口：锁序 write_gate → session_gate 与语句路径一致。独占类
        // （T12-R4/D15）——与一切登记持有互斥（现行语义不变），并排除一切
        // 语句级共享持有（窗口内写语句在叶入口按预算排队，S5）。
        let _write_gate = self.write_gate.write().await;
        // 调用方丢弃本 future 时窗口可能停在 quiesce 上走不到恢复——守卫在
        // Drop 时把恢复排上运行时（`checkpoint` 同款）。
        let mut resume_on_drop = ResumeOnDrop::arm(wal.clone());
        let (summary, deferred): (Result<BackupSummary>, Vec<InTxParticipant>) = {
            let _session = wal.session_gate().lock().await;
            async {
                // 与 `checkpoint_under_session_gate` 同序：回收 → 窄化发布 →
                // 改名收敛 → 未决组复判 → quiesce → 九步。回收/发布失败不
                // quiesce。MS65 Iter002（T10）：改名收敛幂等（已新名 = 零写
                // 确认），失败不进入窗口（意图保留在 WAL）。
                // ISS113：已持 session_gate，用已持锁回收；参与库延迟至解锁后。
                let (reclaim_result, deferred) = self.reclaim_own_abandoned_locked().await;
                let summary = match reclaim_result {
                    Err(e) => Err(e),
                    Ok(()) => {
                        async {
                            self.table_manager.publish_committed_narrowings().await?;
                            self.table_manager.publish_committed_renames().await?;
                            if self.has_pending_groups() {
                                return Err(StorageError::ExecutionError(format!(
                                    "backup refused: cross-file transaction groups are pending: {}",
                                    self.path.display()
                                )));
                            }
                            if self.transaction_manager.has_unresolved_commit_states().await {
                                return Err(StorageError::ExecutionError(
                                    "backup refused: unresolved commit outcome or local finalization pending"
                                        .to_string(),
                                ));
                            }
                            if let Some(error) = wal.fatal_error() {
                                return Err(StorageError::WalError(error.to_string()));
                            }
                            wal.quiesce_for_checkpoint().await;
                            if let Some(error) = wal.fatal_error() {
                                return Err(StorageError::WalError(error.to_string()));
                            }
                            manager
                                .checkpoint(|| self.transaction_manager.current_tx_id())
                                .await
                                .map(|_captured_lsn| ())
                                .map_err(|e| StorageError::WalError(e.to_string()))?;
                            // 九步完成（或零工作早退）后 `.db` 即 checkpoint-clean 完整
                            // 态——字节级拷贝。
                            tokio::fs::copy(self.path(), dest).await?;
                            // 窗口内逐基表行数取样（读语句不取任何闸门，窗口内可执行）。
                            self.sample_table_rows().await
                        }
                        .await
                    }
                };
                (summary, deferred)
            }
            .await
        };
        // quiesce 之后的任何错误路径先 resume 再返回；正常路径显式恢复后
        // 解除守卫，避免 Drop 再排一次。
        wal.resume_after_checkpoint().await;
        resume_on_drop.disarm();
        drop(_write_gate);
        let deferred_result = self.reclaim_deferred_participants(deferred).await;
        self.reclaim_peer_abandoned().await;
        let summary = summary?;
        deferred_result?;
        Ok(summary)
    }

    /// 窗口内逐基表行数取样：catalog 基表枚举 + 既有执行通道
    /// `SELECT COUNT(*)`（引号标识符与裸名解析同值，ast `quote_style`）。
    /// 视图不进 catalog、系统表为读源虚拟注册——两者天然不参与。
    async fn sample_table_rows(&self) -> Result<BackupSummary> {
        let mut table_rows = BTreeMap::new();
        for row in self.table_manager.catalog().scan_tables().await? {
            if row.kind != CatalogKind::Table {
                continue;
            }
            let count = self.table_row_count(&row.table_name).await?;
            table_rows.insert(row.table_name.clone(), count);
        }
        Ok(BackupSummary { table_rows })
    }

    /// 单基表行数——既有执行通道的 `SELECT COUNT(*)`，错误点名表与原因。
    async fn table_row_count(&self, table: &str) -> Result<u64> {
        let failure = |detail: String| {
            StorageError::ExecutionError(format!(
                "backup row sampling failed for table '{table}': {detail}"
            ))
        };
        let outcome = self
            .execute_sql(&format!("SELECT COUNT(*) FROM \"{table}\""))
            .await
            .map_err(|e| failure(e.message))?;
        let SqlOutcome::Rows { rows, .. } = outcome else {
            return Err(failure("expected a row-producing statement".to_string()));
        };
        let Some(cell) = rows.first().and_then(|row| row.first()) else {
            return Err(failure("COUNT(*) returned no rows".to_string()));
        };
        match cell {
            Value::Int(n) if *n >= 0 => Ok(*n as u64),
            Value::Int(n) => Err(failure(format!("COUNT(*) returned {n}"))),
            other => Err(failure(format!("COUNT(*) returned {other:?}"))),
        }
    }

    /// T6（change ms60-cross-file-commit Iteration 001 / Cycle 000）：未决组
    /// 登记——幂等。必须在准备记录追加**之前**调用（先落册后落记录，堵住
    /// 「准备记录已落而门控未生效」的截断窗口；T7 组协议原语消费）。
    pub(crate) fn register_pending_group(&self, group_id: u64) {
        self.pending_group_ids.lock().unwrap().insert(group_id);
    }

    /// T6（ms60）：未决组注销——存在即删。必须在终局记录持久**之后**调用
    /// （T7 组协议原语消费）。
    pub(crate) fn unregister_pending_group(&self, group_id: u64) {
        self.pending_group_ids.lock().unwrap().remove(&group_id);
    }

    /// T6（ms60）：门控判定——未决组集合非空。
    pub(crate) fn has_pending_groups(&self) -> bool {
        !self.pending_group_ids.lock().unwrap().is_empty()
    }

    /// ISS113：本库是否仍登记该未决组（组提交收敛等待用）。
    fn has_pending_group(&self, group_id: u64) -> bool {
        self.pending_group_ids.lock().unwrap().contains(&group_id)
    }

    /// MS70 T2：未决组 id 排序快照（错误报告稳定）。
    fn pending_group_ids_snapshot(&self) -> Vec<u64> {
        let mut ids: Vec<u64> = self
            .pending_group_ids
            .lock()
            .unwrap()
            .iter()
            .copied()
            .collect();
        ids.sort_unstable();
        ids
    }

    /// MS60 Iter003（T8）：参与注册表查询——主逻辑事务在该库（按 `Arc` 同一
    /// 实例判定）已登记的参与事务 id。未登记返回 `None`。
    pub(crate) fn in_tx_participant_tx_id(
        &self,
        main_tx_id: u64,
        db: &Arc<Database>,
    ) -> Option<u64> {
        let registry = self.in_tx_participants.lock().unwrap();
        registry
            .get(&main_tx_id)?
            .iter()
            .find(|participant| Arc::ptr_eq(&participant.db, db))
            .map(|participant| participant.tx_id)
    }

    /// MS60 Iter003（T8）：参与注册表登记——每逻辑事务每文件一个（已登记
    /// 即保持既有参与事务，跨语句存活）；登记点在语句执行臂的写尝试面
    /// （A2：仅发起过写尝试的附加文件进组）。无 I/O。
    pub(crate) fn register_in_tx_participant(
        &self,
        main_tx_id: u64,
        db: Arc<Database>,
        participant_tx_id: u64,
    ) {
        let mut registry = self.in_tx_participants.lock().unwrap();
        let members = registry.entry(main_tx_id).or_default();
        if members
            .iter()
            .any(|participant| Arc::ptr_eq(&participant.db, &db))
        {
            return;
        }
        members.push(InTxParticipant {
            db,
            tx_id: participant_tx_id,
        });
    }

    /// MS60 Iter003（T9）：参与注册表取出——移除并返回该主逻辑事务的参与
    /// 成员清单。`commit` / `rollback` 组分流的清册点：取出即清册（会话内
    /// 内存，无残留）。
    pub(crate) fn take_in_tx_participants(&self, main_tx_id: u64) -> Vec<InTxParticipant> {
        self.in_tx_participants
            .lock()
            .unwrap()
            .remove(&main_tx_id)
            .unwrap_or_default()
    }

    // ------------------------------------------------------------------
    // MS62 Iteration 002（T9）：写闸门守卫——预算等待 / 显式事务持有注册表
    // ------------------------------------------------------------------

    /// 写闸门独占预算等待：预算内取得返回写 guard（`OwnedRwLockWriteGuard`
    /// ——可存入持有注册表，随取出释放）；超预算 → `DatabaseLocked` 族
    /// 点名（`database is locked: <点名义>`，sqlstate None——经既有语句
    /// 错误漏斗面，CLI 语句面 exit 3，退出码矩阵零新增）。`Some(0)` 语义 =
    /// 进程内即时判定（timeout 0 包裹下，无竞争锁首次 poll 即就绪；有竞争
    /// 即 Elapsed——不适用文件锁 8ms 可见性下限）。消费面 = 显式事务写语句
    /// 在两登记点取得（持至事务终结）、路由附加目标 DML 臂、默认 RR/RC 的
    /// 6 个 DML/CALL 形状 auto-commit 语句、`backup_to` 停写窗口与
    /// Serializable 全部 15 个写形状的语句级持有。
    pub(crate) async fn acquire_write_gate(
        &self,
    ) -> std::result::Result<tokio::sync::OwnedRwLockWriteGuard<()>, SqlError> {
        let notify = self.transaction_manager.abandoned_notify();
        let deadline = tokio::time::Instant::now() + self.lock_wait_budget;
        loop {
            let notified = notify.notified();
            tokio::pin!(notified);
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            tokio::select! {
                biased;
                acquired = tokio::time::timeout(remaining, self.write_gate.clone().write_owned()) => {
                    return match acquired {
                        Ok(guard) => Ok(guard),
                        Err(_) => Err(self.write_gate_locked_error()),
                    };
                }
                _ = &mut notified => {
                    let _ = self.reclaim_abandoned_implicit_transactions().await;
                }
            }
        }
    }

    fn write_gate_locked_error(&self) -> SqlError {
        let e = StorageError::DatabaseLocked(format!(
            "write gate held by another writer: {}",
            self.path.display()
        ));
        SqlError {
            message: e.to_string(),
            sqlstate: None,
        }
    }

    /// MS69 Iteration 003（T9/D9）：写闸门共享预算等待——默认 RR/RC 的 9 个
    /// DDL 形状 auto-commit 语句级持有取共享 guard（`OwnedRwLockReadGuard`）。
    /// 同一 `lock_wait_budget`、同一 `DatabaseLocked` 文案与 `sqlstate: None`
    /// 漏斗面；对独占持有者与 `backup_to` 停写窗口按同一预算通道排队/超时。
    /// `Some(0)` 语义同独占类。
    pub(crate) async fn acquire_write_gate_shared(
        &self,
    ) -> std::result::Result<tokio::sync::OwnedRwLockReadGuard<()>, SqlError> {
        let notify = self.transaction_manager.abandoned_notify();
        let deadline = tokio::time::Instant::now() + self.lock_wait_budget;
        loop {
            let notified = notify.notified();
            tokio::pin!(notified);
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            tokio::select! {
                biased;
                acquired = tokio::time::timeout(remaining, self.write_gate.clone().read_owned()) => {
                    return match acquired {
                        Ok(guard) => Ok(guard),
                        Err(_) => Err(self.write_gate_locked_error()),
                    };
                }
                _ = &mut notified => {
                    let _ = self.reclaim_abandoned_implicit_transactions().await;
                }
            }
        }
    }

    /// 本事务 id 是否已持有写闸门（显式事务后续写语句的防重入判定——
    /// 闸门写持有非重入，登记命中即直接进入）。
    pub(crate) fn tx_write_gate_held(&self, tx_id: u64) -> bool {
        self.in_tx_write_guards.lock().unwrap().contains_key(&tx_id)
            || self
                .auto_commit_write_guards
                .lock()
                .unwrap()
                .contains_key(&tx_id)
    }

    /// 登记显式事务的写闸门 guard（幂等：已持有即丢弃新 guard——同事务
    /// 并发首写的病态竞态兜底）。guard 存入注册表即脱离本语句作用域，
    /// 持至事务终结释放。
    pub(crate) fn register_tx_write_gate(
        &self,
        tx_id: u64,
        guard: tokio::sync::OwnedRwLockWriteGuard<()>,
    ) {
        self.in_tx_write_guards
            .lock()
            .unwrap()
            .entry(tx_id)
            .or_insert(guard);
    }

    /// MS70 T6：登记 auto-commit 隐式事务的语句级写闸门（主库/附加目标或
    /// 路由携带），并返回语句作用域租约（保留至当前语句函数返回/取消）。
    pub(crate) fn register_auto_commit_write_gates(
        &self,
        tx_id: u64,
        gates: Vec<AutoCommitWriteGate>,
        peer_notify: Option<Arc<tokio::sync::Notify>>,
    ) -> StatementGateLease {
        {
            let mut map = self.auto_commit_write_guards.lock().unwrap();
            let entry = map.entry(tx_id).or_insert_with(|| AutoCommitGateEntry {
                gates: Vec::new(),
                statement_alive: true,
                terminal_done: false,
            });
            entry.gates.extend(gates);
        }
        StatementGateLease {
            map: self.auto_commit_write_guards.clone(),
            tx_id,
            peer_notify,
        }
    }

    /// MS70 T6：终局释放点——显式事务写闸门立即取出释放；auto-commit 写
    /// 闸门标记终局完成，并在语句作用域已结束（或此刻结束）时释放。
    /// guard 都在锁外 drop（幂等、不阻塞、不取锁）。只有阶段已清除的终局
    /// 路径调用；未决/fail-stop 阶段保留登记与闸门。
    pub(crate) fn release_terminal_write_gates(&self, tx_id: u64) {
        let explicit = self.in_tx_write_guards.lock().unwrap().remove(&tx_id);
        drop(explicit);
        let removed = {
            let mut map = self.auto_commit_write_guards.lock().unwrap();
            match map.get_mut(&tx_id) {
                Some(entry) => {
                    entry.terminal_done = true;
                    if !entry.statement_alive {
                        map.remove(&tx_id)
                    } else {
                        None
                    }
                }
                None => None,
            }
        };
        drop(removed);
    }

    /// MS33 Iteration 001（T2.1）：受控 I/O 失败开关——arm 一次后，主库下一
    /// 次同型数据页写入 / WAL fsync 在系统调用前返回携带固定标记的错误并自
    /// 清除（`injected io failure (write_page)` / `injected io failure (wal
    /// fsync)`）。共享单元经 `Arc` 克隆共享（`schema_version` 先例）；只接线
    /// 主库 `FileStorage` / `WalWriter`——`:memory:` 无文件通道，ATTACH 附加
    /// 库持有各自独立的单元，arm 不波及。
    pub fn arm_io_failure(&self, point: IoFailPoint) {
        *self.io_failpoint.lock().unwrap() = Some(point);
    }

    /// MS60 Iter004（T11/D12）：注册一个调用方操作（lib API 唯一注册面）。
    ///
    /// - 键按操作名小写归一（与 `register_table` 表名纪律一致）。
    /// - 重复名 → `Err` 点名，已有注册不受影响（不覆盖）。
    /// - 纯内存插入：不写目录、无伴生文件、无 WAL 记录；有效期 per-open
    ///   （克隆句柄共享、close 后重开为空）。
    pub fn register_operation(
        &self,
        name: &str,
        arity: usize,
        handler: OperationHandler,
    ) -> std::result::Result<(), SqlError> {
        let key = name.to_lowercase();
        let mut registry = self.operations.lock().unwrap();
        if registry.contains_key(&key) {
            return Err(SqlError {
                message: format!("Operation '{}' is already registered", key),
                sqlstate: None,
            });
        }
        registry.insert(key, RegisteredOperation { arity, handler });
        Ok(())
    }

    /// MS60 Iter004（T11）：计划期快照——操作名（小写）→ arity。CALL 计划臂
    /// 的名字/arity 检查消费（`set_operations` 注入）；空表即 serve/CLI 形态
    /// 的恒空注册表（计划期 42883 点名拒绝）。
    pub(crate) fn operations_snapshot(&self) -> HashMap<String, usize> {
        self.operations
            .lock()
            .unwrap()
            .iter()
            .map(|(name, entry)| (name.clone(), entry.arity))
            .collect()
    }

    /// MS60 Iter004（T11）：执行期 handler 取出（`Arc` 克隆，注册表不被持有）。
    /// 计划与执行之间注册表被清（同一次打开内无删除面，防御性兜底）或名字
    /// 不存在时为 `None`。
    pub(crate) fn operation_handler(&self, name: &str) -> Option<RegisteredOperation> {
        self.operations.lock().unwrap().get(name).cloned()
    }
}

/// 公开 `checkpoint` 被取消时恢复刷盘循环。
///
/// `resume_after_checkpoint` 不取得会话闸门。正常返回路径先显式恢复再解除
/// 守卫，避免 Drop 再排一次。
struct ResumeOnDrop {
    wal: Arc<WALBuffer>,
    armed: bool,
}

impl ResumeOnDrop {
    fn arm(wal: Arc<WALBuffer>) -> Self {
        Self { wal, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for ResumeOnDrop {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let wal = self.wal.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                wal.resume_after_checkpoint().await;
            });
        }
    }
}

/// MS31 Iteration 002（T10）：预编译语句的自持状态。
struct PreparedState {
    /// 自持计划——不经 plan cache（prepare 与执行都不读写缓存）。
    plan: PhysicalPlan,
    /// 语句内占位符个数（prepare 期确定）。
    param_count: usize,
    /// 计划构建时的 schema 版本戳快照。
    schema_version: u64,
}

/// MS31 Iteration 002（T10）：可复用预编译语句。
///
/// prepare 一次、多次带参执行：计划在 prepare 期构建一次并自持，执行时把
/// 参数物化到计划副本上。schema 变化（DDL / CTAS）后版本戳递增，执行时
/// 透明 re-plan——结果与直接执行一致。
///
/// `&self` 共享安全：每次执行持有计划副本；同一条语句的并发执行经闸门
/// 串行化——计划树内的参数节点是共享可变状态（见 [`PreparedStatement::execute`]）。
pub struct PreparedStatement {
    /// 库实例（`Database` 字段全为 `Arc`，克隆与既有 `Arc<Database>` 消费者
    /// 同型）。
    db: Database,
    /// 语句文本——re-plan 时重新解析。
    sql: String,
    /// 自持计划与版本戳快照。
    state: std::sync::Mutex<PreparedState>,
    /// 同一条预编译语句的并发执行闸门。
    exec_gate: tokio::sync::Mutex<()>,
}

impl std::fmt::Debug for PreparedStatement {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedStatement")
            .field("sql", &self.sql)
            .finish()
    }
}

/// MS59 T2（design D5）：预编译语句 describe 的结果。
pub struct PreparedDescription {
    /// 语句占位符个数（当前计划）。
    pub param_count: usize,
    /// 行语句的输出列描述（列名 + 声明类型；类型不可得的槽为 `None`）。
    /// 非行语句为 `None`（协议面产 NoData）。
    pub columns: Option<Vec<ColumnMeta>>,
}

impl PreparedStatement {
    /// 带参执行一次预编译语句。
    ///
    /// 参数注入与执行在同一闸门内完成：计划树内的参数节点是**计划树共享的
    /// 可变状态**（`ExpressionRef = Arc<dyn Expression>`，`PhysicalPlan` 的
    /// `Clone` 是浅克隆——表达式子树在副本间共享），并发执行同一条预编译
    /// 语句必须串行化，否则后执行者会覆盖前执行者的参数值。不同预编译语句
    /// 各有闸门，互不阻塞。
    ///
    /// 参数个数与语句占位符个数不符时在执行前点名（文案与 SQLSTATE 与参数
    /// 化执行通道同源）。
    pub async fn execute(&self, params: &[Value]) -> std::result::Result<SqlOutcome, SqlError> {
        let _gate = self.exec_gate.lock().await;
        let (mut plan, param_count) = self.resolve_plan().await?;
        check_param_count(param_count, params)?;
        if !params.is_empty() {
            crate::pipeline::materialize_params(&mut plan, params);
        }
        crate::pipeline::execute_stage(&self.db, plan).await
    }

    /// 在既有显式事务内带参执行一次预编译语句。
    ///
    /// 事务语义与 [`Database::execute_in_tx_with_params`] 一致——DML 消费调用
    /// 方事务的 `tx_id`，快照与可见性语义不变。
    pub async fn execute_in_tx(
        &self,
        params: &[Value],
        tx: &Transaction,
    ) -> std::result::Result<SqlOutcome, SqlError> {
        if let Err(e) = self.db.transaction_manager.validate_handle(tx).await {
            return Err(SqlError {
                message: e.to_string(),
                sqlstate: e.sqlstate().map(str::to_string),
            });
        }
        let _gate = self.exec_gate.lock().await;
        let (mut plan, param_count) = self.resolve_plan().await?;
        check_param_count(param_count, params)?;
        if !params.is_empty() {
            crate::pipeline::materialize_params(&mut plan, params);
        }
        crate::pipeline::execute_stage_in_tx(&self.db, plan, tx.id()).await
    }

    /// 取本次执行要用的计划——版本戳匹配则复用自持计划；不匹配则透明
    /// re-plan（完整重跑 parse + 编号 + 计划，不只重跑计划——语句文本对应的
    /// AST 可能因 schema 变化走不同计划路径），并更新自持计划与版本戳。
    async fn resolve_plan(&self) -> std::result::Result<(PhysicalPlan, usize), SqlError> {
        {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.schema_version == self.db.schema_version() {
                return Ok((state.plan.clone(), state.param_count));
            }
        }
        // 版本戳取**重跑计划之前**的读数（保守，理由同 `Database::prepare`）。
        let version_before_replan = self.db.schema_version();
        let (plan, param_count) = crate::pipeline::plan_prepared(&self.db, &self.sql).await?;
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.plan = plan.clone();
            state.param_count = param_count;
            state.schema_version = version_before_replan;
        }
        Ok((plan, param_count))
    }

    /// MS59 T2（design D5）：读取计划级描述——参数个数与输出列。
    ///
    /// 与 [`PreparedStatement::execute`] 同源的 [`PreparedStatement::resolve_plan`]
    /// （版本戳命中复用自持计划，失配透明 re-plan）。只读计划快照、不执行
    /// 语句，不取 `exec_gate`；写回仅发生在 re-plan 路径，与既有 state Mutex
    /// 的并发窗口同现状（批内消息串行处理，无新增竞争面）。
    pub async fn describe(&self) -> std::result::Result<PreparedDescription, SqlError> {
        let (plan, param_count) = self.resolve_plan().await?;
        let columns = crate::pipeline::describe_plan_columns(&self.db, &plan).await;
        Ok(PreparedDescription {
            param_count,
            columns,
        })
    }
}

/// 参数个数校验——与参数化执行通道同文案同 SQLSTATE。
fn check_param_count(param_count: usize, params: &[Value]) -> std::result::Result<(), SqlError> {
    if param_count != params.len() {
        return Err(crate::pipeline::parameter_count_mismatch(
            param_count,
            params.len(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline::{bump_schema_version, commit_table_stats};
    use crate::table_stats::ColumnStat;

    async fn memory_db(statements: &[&str]) -> Database {
        let db = Database::open_in_memory().await.unwrap();
        for sql in statements {
            db.execute_sql(sql).await.unwrap();
        }
        db
    }

    #[tokio::test]
    async fn table_stats_empty_table_is_saved() {
        let db = memory_db(&["CREATE TABLE t (id INT, name STRING)"]).await;
        db.execute_sql("ANALYZE TABLE t").await.unwrap();
        let saved = db
            .table_stats_snapshot()
            .remove("t")
            .expect("empty table saved");
        assert_eq!(
            saved,
            vec![
                ColumnStat {
                    name: "id".into(),
                    row_count: 0,
                    null_count: 0,
                    ndv: 0,
                },
                ColumnStat {
                    name: "name".into(),
                    row_count: 0,
                    null_count: 0,
                    ndv: 0,
                },
            ]
        );
    }

    #[tokio::test]
    async fn table_stats_second_table_survives_another_analyze() {
        let db = memory_db(&[
            "CREATE TABLE t (id INT)",
            "CREATE TABLE u (id INT)",
            "INSERT INTO t VALUES (1)",
        ])
        .await;
        db.execute_sql("ANALYZE TABLE t").await.unwrap();
        db.execute_sql("ANALYZE TABLE u").await.unwrap();
        let snapshot = db.table_stats_snapshot();
        assert_eq!(snapshot["t"][0].row_count, 1);
        assert_eq!(snapshot["u"][0].row_count, 0);
    }

    #[tokio::test]
    async fn table_stats_bump_schema_version_drops_snapshot() {
        let db = memory_db(&["CREATE TABLE t (id INT)"]).await;
        db.execute_sql("ANALYZE TABLE t").await.unwrap();
        assert!(db.table_stats_snapshot().contains_key("t"));
        bump_schema_version(&db);
        assert!(db.table_stats_snapshot().is_empty());
    }

    #[tokio::test]
    async fn table_stats_reopen_snapshot_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.db");
        {
            let db = Database::open(&path).await.unwrap();
            db.execute_sql("CREATE TABLE t (id INT)").await.unwrap();
            db.execute_sql("ANALYZE TABLE t").await.unwrap();
            assert!(db.table_stats_snapshot().contains_key("t"));
            db.close().await.unwrap();
        }
        let db = Database::open(&path).await.unwrap();
        assert!(db.table_stats_snapshot().is_empty());
    }

    #[tokio::test]
    async fn table_stats_stale_version_does_not_write() {
        let db = memory_db(&["CREATE TABLE t (id INT)", "INSERT INTO t VALUES (1)"]).await;
        db.execute_sql("ANALYZE TABLE t").await.unwrap();
        let before = db.table_stats_snapshot();
        let version = db.schema_version();
        let error = commit_table_stats(
            &db,
            "t",
            vec![ColumnStat {
                name: "id".into(),
                row_count: 99,
                null_count: 7,
                ndv: 3,
            }],
            version + 1,
        )
        .expect_err("stale version should abort");
        assert_eq!(error.message, "ANALYZE aborted because the schema changed");
        assert_eq!(error.sqlstate.as_deref(), Some("58000"));
        assert_eq!(db.schema_version(), version);
        assert_eq!(db.table_stats_snapshot(), before);
    }

    #[tokio::test]
    async fn table_stats_memory_limit_does_not_write() {
        let db = memory_db(&["CREATE TABLE t (id INT)", "INSERT INTO t VALUES (1)"]).await;
        let version = db.schema_version();
        db.set_query_memory_limit(1);
        let error = db.execute_sql("ANALYZE TABLE t").await.unwrap_err();
        assert_eq!(
            error.message,
            "Execution error: query memory limit exceeded (limit 1 bytes)"
        );
        assert_eq!(error.sqlstate.as_deref(), Some("53200"));
        assert_eq!(db.schema_version(), version);
        assert!(db.table_stats_snapshot().is_empty());
    }

    /// MS59 T2（design D5）：describe 报告参数个数与 plan 级列描述（列名 +
    /// 声明类型，`open_rows` 同一条链）。
    #[tokio::test]
    async fn prepared_statement_describe_reports_param_count_and_columns() {
        let db = memory_db(&[
            "CREATE TABLE t (id INT PRIMARY KEY, name STRING)",
            "INSERT INTO t VALUES (1, 'a')",
        ])
        .await;
        let prepared = db
            .prepare("SELECT name FROM t WHERE id = $1")
            .await
            .unwrap();
        let description = prepared.describe().await.unwrap();
        assert_eq!(description.param_count, 1);
        let columns = description
            .columns
            .expect("row-producing statement must have columns");
        assert_eq!(columns.len(), 1);
        assert_eq!(columns[0].name, "name");
        assert!(
            matches!(columns[0].column_type, Some(ColumnType::String(_))),
            "got: {:?}",
            columns[0].column_type
        );
    }

    /// MS59 T2：非行语句 describe——`columns: None`，参数个数仍可用。
    #[tokio::test]
    async fn prepared_statement_describe_non_row_statement_has_no_columns() {
        let db = memory_db(&["CREATE TABLE t (id INT PRIMARY KEY)"]).await;
        let prepared = db.prepare("INSERT INTO t VALUES ($1)").await.unwrap();
        let description = prepared.describe().await.unwrap();
        assert_eq!(description.param_count, 1);
        assert!(description.columns.is_none());
    }

    /// MS59 T2：类型不可得的表达式列——`column_type: None` 诚实表示
    /// （D12 的 OID 0 路径来源）。
    #[tokio::test]
    async fn prepared_statement_describe_unknown_type_slot_is_none() {
        let db = memory_db(&["CREATE TABLE t (id INT PRIMARY KEY)"]).await;
        let prepared = db
            .prepare("SELECT COUNT(*) FROM t WHERE id = $1")
            .await
            .unwrap();
        let description = prepared.describe().await.unwrap();
        assert_eq!(description.param_count, 1);
        let columns = description.columns.unwrap();
        assert_eq!(columns.len(), 1);
        assert_eq!(columns[0].column_type, None);
    }

    // change ms60-cross-file-commit Iteration 001 / Cycle 000（T6 / R5-S8）：
    // checkpoint 组门控。

    /// 未决组存在 → checkpoint 整体拒绝（`PendingTransactionGroups`，WAL 与
    /// 位点文件字节不动，记录物理保留）；注销后既有截断行为恢复。三个消费
    /// 点（显式 checkpoint、close、自动水位）同走 `checkpoint_under_session_gate`。
    /// pre-fix：无门控 → 九步截断（RED）。
    #[tokio::test]
    async fn pending_group_checkpoint_returns_error_and_preserves_wal_and_site() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.db");
        {
            let db = Database::open(&path).await.unwrap();
            db.execute_sql("CREATE TABLE t (id INT)").await.unwrap();
            db.execute_sql("INSERT INTO t VALUES (1)").await.unwrap();
            db.close().await.unwrap();
        } // drop 释放 advisory 锁（catalog_durability_test 先例）

        let db = Database::open(&path).await.unwrap();
        db.execute_sql("INSERT INTO t VALUES (2)").await.unwrap();

        let wal_path = path.with_extension("wal");
        let site_path = path.with_extension("checkpoint");
        let wal_len_before = std::fs::metadata(&wal_path).unwrap().len();
        let site_before = std::fs::read(&site_path).unwrap();

        db.register_pending_group(7);
        let err = db
            .checkpoint()
            .await
            .expect_err("a pending group must reject explicit checkpoint");
        match &err {
            StorageError::PendingTransactionGroups { group_ids } => {
                assert_eq!(group_ids, &vec![7], "error must name the pending group id");
            }
            other => panic!("expected PendingTransactionGroups, got {other:?}"),
        }
        assert!(
            err.to_string().contains("pending"),
            "pending-group error must mention pending: {err}"
        );
        assert_eq!(err.sqlstate(), None);
        assert_eq!(
            std::fs::metadata(&wal_path).unwrap().len(),
            wal_len_before,
            "a pending group must keep the WAL byte for byte (no truncation)"
        );
        assert_eq!(
            std::fs::read(&site_path).unwrap(),
            site_before,
            "a pending group must keep the site file byte for byte"
        );

        db.unregister_pending_group(7);
        db.checkpoint().await.unwrap();
        assert!(
            std::fs::metadata(&wal_path).unwrap().len() < wal_len_before,
            "after unregister the existing truncation must happen again"
        );
        db.close().await.unwrap();
    }

    /// MS60 Iter003（T9）：参与注册表语义——登记幂等（每逻辑事务每文件一个）、
    /// 按库实例查询、取出即清册。
    #[tokio::test]
    async fn in_tx_participant_registry_register_query_take() {
        let main = Database::open_in_memory().await.unwrap();
        let other = Arc::new(Database::open_in_memory().await.unwrap());
        let third = Arc::new(Database::open_in_memory().await.unwrap());

        // 未登记 → None；取出空。
        assert_eq!(main.in_tx_participant_tx_id(1, &other), None);
        assert!(main.take_in_tx_participants(1).is_empty());

        // 登记两参与成员（同库重复登记幂等）。
        main.register_in_tx_participant(1, other.clone(), 100);
        main.register_in_tx_participant(1, other.clone(), 100);
        main.register_in_tx_participant(1, third.clone(), 200);

        assert_eq!(main.in_tx_participant_tx_id(1, &other), Some(100));
        assert_eq!(main.in_tx_participant_tx_id(1, &third), Some(200));
        // 其他主事务键互不可见。
        assert_eq!(main.in_tx_participant_tx_id(2, &other), None);

        let taken = main.take_in_tx_participants(1);
        assert_eq!(taken.len(), 2, "two participants registered");
        assert!(taken
            .iter()
            .any(|p| Arc::ptr_eq(&p.db, &other) && p.tx_id == 100));
        assert!(taken
            .iter()
            .any(|p| Arc::ptr_eq(&p.db, &third) && p.tx_id == 200));

        // 取出即清册：再取为空、查询为 None。
        assert!(main.take_in_tx_participants(1).is_empty());
        assert_eq!(main.in_tx_participant_tx_id(1, &other), None);
    }

    /// MS60 Iter004（T11）：操作注册表——登记（键小写归一）、重名点名（不覆盖）、
    /// arity 快照、handler 取出、克隆句柄共享、per-open 有效期（重开为空）、
    /// 注册零持久化（WAL 无新记录）。
    /// RED = `register_operation` 符号不存在（编译失败）。
    #[tokio::test]
    async fn register_operation_registers_reports_duplicates_and_per_open_validity() {
        let noop: OperationHandler = Arc::new(|_ctx, _args| Box::pin(async { Ok(()) }));

        // 文件库：重开见 per-open 有效期与 WAL 零记录。
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ops.db");
        let wal_path = path.with_extension("wal");
        {
            let db = Database::open(&path).await.unwrap();
            db.execute_sql("CREATE TABLE t (id INT)").await.unwrap();
            db.checkpoint().await.unwrap();
            let wal_bytes_before = std::fs::metadata(&wal_path).unwrap().len();

            // (a) 登记：键小写归一。
            db.register_operation("AddRow", 2, noop.clone())
                .expect("first registration must succeed");
            // (c) arity 经快照可查。
            assert_eq!(db.operations_snapshot().get("addrow"), Some(&2));
            // pub(crate) handler 取出：命中与未命中。
            assert!(db.operation_handler("addrow").is_some());
            assert!(db.operation_handler("nope").is_none());
            // (b) 重复名 → Err 点名，已有注册不受影响（不覆盖）。
            let duplicate = db
                .register_operation("addrow", 3, noop.clone())
                .expect_err("duplicate registration must fail");
            assert!(duplicate.message.contains("addrow"));
            assert_eq!(db.operations_snapshot().get("addrow"), Some(&2));
            // (d) 同一次打开的克隆句柄共享注册表。
            let clone = db.clone();
            assert!(clone.operation_handler("addrow").is_some());
            assert_eq!(clone.operations_snapshot().get("addrow"), Some(&2));
            // (e) 注册不写 WAL：注册前后 WAL 字节不变。
            assert!(!db.wal_pending_at_open());
            assert_eq!(
                std::fs::metadata(&wal_path).unwrap().len(),
                wal_bytes_before,
                "registration must not append any WAL record"
            );

            db.close().await.unwrap();
        }
        // (d) 重开的新实例查询为空（有效期 per-open）。
        let reopened = Database::open(&path).await.unwrap();
        assert!(
            reopened.operations_snapshot().is_empty(),
            "operations must not survive a reopen"
        );
        assert!(reopened.operation_handler("addrow").is_none());
        reopened.close().await.unwrap();

        // 内存库同样具备注册面（组装点单一）。
        let memory = Database::open_in_memory().await.unwrap();
        memory
            .register_operation("op", 0, noop)
            .expect("memory db registration must succeed");
        assert_eq!(memory.operations_snapshot().get("op"), Some(&0));
    }

    /// MS60 Iter003（T9）：多文件隐式守卫组合面——组合守卫析构逐文件登记，
    /// 各文件下一个触发点回收中止；disarm 后析构不登记。
    #[tokio::test]
    async fn multi_file_implicit_tx_guard_registers_on_drop_and_reclaims() {
        let main = Database::open_in_memory().await.unwrap();
        main.execute_sql("CREATE TABLE t (id INT)").await.unwrap();
        let other = Arc::new(Database::open_in_memory().await.unwrap());
        other.execute_sql("CREATE TABLE u (id INT)").await.unwrap();

        // 两文件各自开启显式事务并写入（版本在册）。
        let main_tx = main.begin().await.unwrap();
        main.execute_in_tx("INSERT INTO t VALUES (1)", &main_tx)
            .await
            .unwrap();
        let other_tx = other.begin().await.unwrap();
        other
            .execute_in_tx("INSERT INTO u VALUES (1)", &other_tx)
            .await
            .unwrap();

        // 组合守卫析构（模拟多文件语句 future 被放弃，未 disarm）→ 逐文件登记。
        {
            let guard = MultiFileImplicitTxGuard::arm(vec![
                (&main, main_tx.id()),
                (other.as_ref(), other_tx.id()),
            ]);
            drop(guard);
        }

        // 各文件下一个回收触发点：登记项回收中止（活跃集清空）。
        main.reclaim_abandoned_implicit_transactions()
            .await
            .unwrap();
        other
            .reclaim_abandoned_implicit_transactions()
            .await
            .unwrap();
        assert!(
            !main
                .transaction_manager
                .active_transactions()
                .await
                .contains(&main_tx.id()),
            "main abandoned tx must be reclaimed"
        );
        assert!(
            !other
                .transaction_manager
                .active_transactions()
                .await
                .contains(&other_tx.id()),
            "participant abandoned tx must be reclaimed"
        );

        // disarm 路径：显式解除后析构不登记、回收为空操作。
        let tx2 = main.begin().await.unwrap();
        {
            let mut guard = MultiFileImplicitTxGuard::arm(vec![(&main, tx2.id())]);
            guard.disarm();
        }
        main.reclaim_abandoned_implicit_transactions()
            .await
            .unwrap();
        assert!(
            main.transaction_manager
                .active_transactions()
                .await
                .contains(&tx2.id()),
            "disarmed guard must not register its tx"
        );
        main.rollback(tx2).await.unwrap();
    }

    /// MS62 T5（S9 未决组臂）：未决组存在时 `backup_to` 点名拒绝且零文件
    /// 副作用（未决组态下单拷 `.db` 不完整——S9）；组清空后备份可用。
    /// 未决组登记面为 `pub(crate)`（外部测试不可达），故落在箱内单测。
    #[tokio::test]
    async fn backup_to_rejects_pending_groups_without_side_effects() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pg.db");
        let dest = dir.path().join("copy.db");
        let db = Database::open(&path).await.unwrap();
        db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY)")
            .await
            .unwrap();

        db.register_pending_group(7);
        let err = db.backup_to(&dest).await.unwrap_err();
        assert!(
            err.to_string().contains("pending"),
            "refusal must name the pending groups: {err}"
        );
        assert!(
            !dest.exists(),
            "refusal must not create any file (zero side effects)"
        );

        db.unregister_pending_group(7);
        let summary = db
            .backup_to(&dest)
            .await
            .expect("backup must succeed once groups clear");
        assert_eq!(summary.table_rows.get("t"), Some(&0));
        db.close().await.unwrap();
    }

    /// MS62 Iteration 002（T9 缺口补齐——回归）：经 in_tx 叶登记写闸门
    /// guard 的事务走放弃回收路径（`abort_by_id`，不经过 commit/rollback
    /// 释放点）时，guard 必须随回收释放——否则下一个写者按预算得到
    /// `DatabaseLocked` 且永不自愈，既有放弃回收机制对写闸门不再完备。
    /// 回收登记面与守卫注册表均为 `pub(crate)`（外部测试不可达），故落在
    /// 箱内单测。
    #[tokio::test]
    async fn reclaim_releases_write_gate_of_abandoned_in_tx_leaf_tx() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open_with_lock_wait(
            &dir.path().join("t.db"),
            IsolationLevel::RepeatableRead,
            None,
            Some(std::time::Duration::ZERO),
        )
        .await
        .unwrap();
        db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY, n INT)")
            .await
            .unwrap();
        db.execute_sql("INSERT INTO t VALUES (1, 0)").await.unwrap();

        // 显式事务经 in_tx 叶写语句登记守卫（持至终结），随后放弃——不
        // commit 也不 rollback；守卫析构登记把 tx id 记入回收登记表
        // （语句 future 被放弃的同型现场）。
        let tx = db.begin().await.unwrap();
        let tx_id = tx.id();
        db.execute_in_tx("UPDATE t SET n = n + 10", &tx)
            .await
            .unwrap();
        assert!(
            db.tx_write_gate_held(tx_id),
            "in_tx leaf write must register the tx gate"
        );
        drop(tx);
        drop(db.implicit_tx_guard(tx_id));

        // 回收触发点：中止 tx + 释放写闸门 guard。
        db.reclaim_abandoned_implicit_transactions().await.unwrap();
        assert!(
            !db.transaction_manager
                .active_transactions()
                .await
                .contains(&tx_id),
            "abandoned tx must be aborted by reclaim"
        );
        assert!(
            !db.tx_write_gate_held(tx_id),
            "reclaim must release the write gate guard of the abandoned tx"
        );

        // 行为证明：零预算下新写事务首写立即成功（任何残留守卫都会即时
        // 失败）；被放弃 tx 的 +10 不落地，只有 +20。
        let tx2 = db.begin().await.unwrap();
        db.execute_in_tx("UPDATE t SET n = n + 20", &tx2)
            .await
            .expect("new writer must acquire the gate immediately after reclaim");
        db.commit(tx2).await.unwrap();
        match db
            .execute_sql("SELECT n FROM t WHERE id = 1")
            .await
            .unwrap()
        {
            SqlOutcome::Rows { rows, .. } => assert_eq!(rows[0][0], Value::Int(20)),
            other => panic!("expected rows, got {other:?}"),
        }

        db.close().await.unwrap();
    }

    /// MS70 T2（R5/S8）：未决组下 `close` 返回 `PendingTransactionGroups`
    /// 错误且不截断 WAL/位点，但仍执行 WAL shutdown（缓冲记录刷出、后台停
    /// 止、再次 shutdown 稳定返回 Ok）。
    #[tokio::test]
    async fn pending_group_close_still_shuts_down_wal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.db");
        {
            let db = Database::open(&path).await.unwrap();
            db.execute_sql("CREATE TABLE t (id INT)").await.unwrap();
            db.execute_sql("INSERT INTO t VALUES (1)")
                .await
                .unwrap();
            db.close().await.unwrap();
        }

        let db = Database::open(&path).await.unwrap();
        let wal = db.wal_buffer.clone().unwrap();
        wal.quiesce_for_checkpoint().await;
        wal.append(WalRecord::BeginTxn { tx_id: 999 }).await;

        let wal_path = path.with_extension("wal");
        let site_path = path.with_extension("checkpoint");
        let wal_len_before = std::fs::metadata(&wal_path).unwrap().len();
        let site_before = std::fs::read(&site_path).unwrap();

        db.register_pending_group(7);
        let err = db
            .close()
            .await
            .expect_err("close with a pending group must report the pending group");
        match &err {
            StorageError::PendingTransactionGroups { group_ids } => {
                assert_eq!(group_ids, &vec![7]);
            }
            other => panic!("expected PendingTransactionGroups, got {other:?}"),
        }
        assert_eq!(
            std::fs::read(&site_path).unwrap(),
            site_before,
            "pending group close must not move the checkpoint site"
        );
        assert!(
            std::fs::metadata(&wal_path).unwrap().len() >= wal_len_before,
            "pending group close must not truncate the WAL"
        );
        let records = {
            let mut reader = WalReader::open(&wal_path).unwrap();
            reader.read_all().unwrap()
        };
        assert!(
            records
                .iter()
                .any(|record| matches!(record, WalRecord::BeginTxn { tx_id } if *tx_id == 999)),
            "close must still flush the WAL buffer during shutdown, got {records:?}"
        );
        let again = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            wal.shutdown(),
        )
        .await
        .expect("repeated shutdown must return promptly");
        assert!(
            again.is_ok(),
            "repeated shutdown after a successful shutdown must be Ok: {again:?}"
        );
        db.unregister_pending_group(7);
    }

    /// MS70 T2（R5）：自动 checkpoint 遇未决组按既有顺延语义返回 Ok 且不
    /// 截断；注销后正常执行并重置字节计数。
    #[tokio::test]
    async fn maybe_auto_checkpoint_defers_on_pending_group() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.db");
        let db = Database::open(&path).await.unwrap();
        db.execute_sql("CREATE TABLE t (id INT)").await.unwrap();
        db.execute_sql("INSERT INTO t VALUES (1)").await.unwrap();
        db.checkpoint().await.unwrap();
        db.set_checkpoint_bytes_threshold(1);

        let wal_path = path.with_extension("wal");
        let site_path = path.with_extension("checkpoint");
        let site_before = std::fs::read(&site_path).unwrap();

        db.register_pending_group(7);
        db.execute_sql("INSERT INTO t VALUES (2)").await.unwrap();
        assert_eq!(
            std::fs::read(&site_path).unwrap(),
            site_before,
            "pending group must defer auto checkpoint without touching the site"
        );
        assert!(
            std::fs::metadata(&wal_path).unwrap().len() > 0,
            "WAL must not be truncated by auto checkpoint while a group is pending"
        );
        db.maybe_auto_checkpoint()
            .await
            .expect("auto checkpoint must defer as Ok while a group is pending");

        db.unregister_pending_group(7);
        db.maybe_auto_checkpoint()
            .await
            .expect("auto checkpoint must run after the pending group clears");
        assert_eq!(
            db.wal_writer.as_ref().unwrap().bytes_appended(),
            0,
            "auto checkpoint after unregister must reset the appended-byte counter"
        );
        db.close().await.unwrap();
    }

    /// MS70 T5（ISS102）：入队后、刷盘确认前取消——提交点已过，终局任务继续；
    /// 刷盘确认后完成提交，运行期与崩溃重开一致、无 AbortTxn。
    #[tokio::test]
    async fn commit_cancel_after_enqueue_before_durable_completes_after_flush() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("enqueue_wait.db");
        let db = Database::open(&path).await.unwrap();
        db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY)")
            .await
            .unwrap();
        db.checkpoint().await.unwrap();
        let wal = db.wal_buffer.clone().unwrap();
        wal.quiesce_for_checkpoint().await;

        let tx = db.begin().await.unwrap();
        let tx_id = tx.id();
        db.execute_in_tx("INSERT INTO t VALUES (1)", &tx)
            .await
            .unwrap();
        let committer = db.clone();
        let handle = tokio::spawn(async move { committer.commit(tx).await });
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if wal.pending_commit_waiters_for_test().contains(&tx_id) {
                    return;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("CommitTxn waiter must be enqueued while WAL is paused");

        // 入队后、刷盘确认前取消调用方 future；记录仍在缓冲、尚未持久。
        handle.abort();
        let _ = handle.await;
        match db.execute_sql("SELECT id FROM t").await.unwrap() {
            SqlOutcome::Rows { rows, .. } => {
                assert!(rows.is_empty(), "enqueued but not durable must stay invisible")
            }
            other => panic!("expected rows, got {other:?}"),
        }

        // 手动刷盘（确定性缝）：CommitTxn 持久确认，终局任务完成提交。
        wal.do_flush().await;
        let trigger = db.begin().await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if !db
                    .transaction_manager
                    .active_transactions()
                    .await
                    .contains(&tx_id)
                {
                    return;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("terminal commit must finish after flush");
        db.rollback(trigger).await.unwrap();
        match db.execute_sql("SELECT id FROM t").await.unwrap() {
            SqlOutcome::Rows { rows, .. } => assert_eq!(rows, vec![vec![Value::Int(1)]]),
            other => panic!("expected rows, got {other:?}"),
        }
        wal.do_flush().await;
        let mut reader = WalReader::open(&path.with_extension("wal")).unwrap();
        let records = reader.read_all().unwrap();
        assert!(
            records
                .iter()
                .any(|r| matches!(r, WalRecord::CommitTxn { tx_id: id, .. } if *id == tx_id)),
            "CommitTxn must persist: {records:?}"
        );
        assert!(
            !records
                .iter()
                .any(|r| matches!(r, WalRecord::AbortTxn { tx_id: id } if *id == tx_id)),
            "post-enqueue cancel must not abort: {records:?}"
        );
        wal.shutdown().await.unwrap();
        drop(db);
        let reopened = Database::open(&path).await.unwrap();
        match reopened.execute_sql("SELECT id FROM t").await.unwrap() {
            SqlOutcome::Rows { rows, .. } => assert_eq!(rows, vec![vec![Value::Int(1)]]),
            other => panic!("expected rows, got {other:?}"),
        }
        reopened.close().await.unwrap();
    }

    /// MS70 T4（ISS92）：失效/非法句柄在任何公开入口被明确拒绝且零 WAL/
    /// 账目副作用；保留的 AlreadyAborted/NotFound 内部防御语义不变。
    #[tokio::test]
    async fn invalid_or_stale_handle_rejected_without_wal_side_effects() {
        use crate::transaction::TransactionError;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stale.db");
        let db = Database::open(&path).await.unwrap();
        db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY)")
            .await
            .unwrap();
        db.execute_sql("INSERT INTO t VALUES (1)").await.unwrap();
        db.checkpoint().await.unwrap();
        let tx = db.begin().await.unwrap();
        let tx_id = tx.id();
        db.execute_in_tx("INSERT INTO t VALUES (2)", &tx)
            .await
            .unwrap();
        db.commit(tx).await.unwrap();
        let wal = db.wal_buffer.clone().unwrap();
        wal.do_flush().await;
        let wal_path = path.with_extension("wal");
        let wal_len_before = std::fs::metadata(&wal_path).map(|m| m.len()).unwrap_or(0);

        let stale = db
            .transaction_manager
            .new_stale_for_test(tx_id, Snapshot::new(tx_id, Vec::new()));
        let err = db.commit(stale).await.unwrap_err();
        assert!(
            matches!(&err, StorageError::Transaction(TransactionError::NotActive(id)) if *id == tx_id),
            "stale commit must be NotActive, got {err:?}"
        );
        assert_eq!(err.sqlstate(), None);

        let stale = db
            .transaction_manager
            .new_stale_for_test(tx_id, Snapshot::new(tx_id, Vec::new()));
        let err = db.rollback(stale).await.unwrap_err();
        assert!(
            matches!(&err, StorageError::Transaction(TransactionError::NotActive(id)) if *id == tx_id),
            "stale rollback must be NotActive, got {err:?}"
        );
        assert_eq!(err.sqlstate(), None);

        let stale = db
            .transaction_manager
            .new_stale_for_test(tx_id, Snapshot::new(tx_id, Vec::new()));
        let err = db
            .execute_in_tx("INSERT INTO t VALUES (3)", &stale)
            .await
            .unwrap_err();
        assert!(err.message.contains("not active"), "got {}", err.message);
        assert_eq!(err.sqlstate, None);
        let stale = db
            .transaction_manager
            .new_stale_for_test(tx_id, Snapshot::new(tx_id, Vec::new()));
        let err = match db.open_rows_in_tx("SELECT id FROM t", &stale).await {
            Ok(_) => panic!("stale open_rows_in_tx must be rejected"),
            Err(e) => e,
        };
        assert!(err.message.contains("not active"), "got {}", err.message);
        assert_eq!(err.sqlstate, None);

        let stmt = db.prepare("SELECT id FROM t").await.unwrap();
        let stale = db
            .transaction_manager
            .new_stale_for_test(tx_id, Snapshot::new(tx_id, Vec::new()));
        let err = stmt.execute_in_tx(&[], &stale).await.unwrap_err();
        assert!(err.message.contains("not active"), "got {}", err.message);
        assert_eq!(err.sqlstate, None);

        let invalid = db.transaction_manager.new_stale_for_test(
            999_999,
            Snapshot::new(999_999, Vec::new()),
        );
        let err = db.commit(invalid).await.unwrap_err();
        assert!(
            matches!(&err, StorageError::Transaction(TransactionError::InvalidHandle(id)) if *id == 999_999),
            "future id handle must be InvalidHandle, got {err:?}"
        );
        assert_eq!(err.sqlstate(), None);

        // 内部/竞态防御保留：已终结 id 的 abort_by_id/commit_by_id 仍给出
        // 既有错误分类，且两者均在写 WAL 之前拒绝。
        let err = db
            .transaction_manager
            .abort_by_id(tx_id, &db.buffer_pool, &HashMap::new())
            .await
            .unwrap_err();
        assert!(
            matches!(&err, StorageError::Transaction(TransactionError::AlreadyAborted(id)) if *id == tx_id),
            "terminal abort_by_id must keep AlreadyAborted, got {err:?}"
        );
        let err = db.transaction_manager.commit_by_id(tx_id).await.unwrap_err();
        assert!(
            matches!(&err, StorageError::Transaction(TransactionError::NotFound(id)) if *id == tx_id),
            "terminal commit_by_id must keep NotFound, got {err:?}"
        );

        wal.do_flush().await;
        let wal_len_after = std::fs::metadata(&wal_path).map(|m| m.len()).unwrap_or(0);
        assert_eq!(
            wal_len_after, wal_len_before,
            "rejected handles must not append CommitTxn/AbortTxn"
        );
        assert!(db.transaction_manager.active_transactions().await.is_empty());
        assert!(db.transaction_manager.tx_versions().await.is_empty());

        // 库仍可用。
        db.execute_sql("INSERT INTO t VALUES (4)").await.unwrap();
        db.close().await.unwrap();
    }

    /// MS70 T1（ISS90）：已持久提交但本地最终化失败（committed-pending）是
    /// 已提交终局——回滚/回收拒绝中止，保持活跃与版本由恢复回填。
    #[tokio::test]
    async fn committed_pending_refuses_abort_and_reclaim() {
        let db = Database::open_in_memory().await.unwrap();
        let tx = db.begin().await.unwrap();
        let tx_id = tx.id();
        db.transaction_manager.mark_committed_pending(tx_id).await;

        let err = db
            .transaction_manager
            .abort_by_id(tx_id, &db.buffer_pool, &HashMap::new())
            .await
            .expect_err("committed-pending transaction must refuse abort");
        assert!(
            matches!(
                &err,
                StorageError::CommittedLocalFinalizationFailed { tx_id: id, .. } if *id == tx_id
            ),
            "abort refusal must classify as committed-pending: {err:?}"
        );
        assert_eq!(err.sqlstate(), None);
        assert!(
            db.transaction_manager
                .active_transactions()
                .await
                .contains(&tx_id),
            "refused abort must keep the transaction active"
        );

        db.reclaim_implicit_tx(tx_id).await.unwrap();
        assert!(
            db.transaction_manager
                .active_transactions()
                .await
                .contains(&tx_id),
            "reclaim must not abort a committed-pending transaction"
        );
        assert!(!db.transaction_manager.is_indeterminate(tx_id).await);
    }

    /// MS70 T2（R5）：未决组使 checkpoint 返回 PendingTransactionGroups；
    /// TRUNCATE 经 checkpoint-first 自然拒绝且表行仍在。
    #[tokio::test]
    async fn truncate_refuses_when_checkpoint_skipped_pending_groups() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.db");
        let db = Database::open(&path).await.unwrap();
        db.execute_sql("CREATE TABLE t (id INT)").await.unwrap();
        db.execute_sql("INSERT INTO t VALUES (1)").await.unwrap();
        db.checkpoint().await.unwrap();

        db.register_pending_group(7);
        let err = db
            .execute_sql("TRUNCATE TABLE t")
            .await
            .expect_err("TRUNCATE must refuse while a pending group blocks checkpoint");
        assert!(
            err.message.contains("pending"),
            "TRUNCATE error must name pending groups: {}",
            err.message
        );
        match db.execute_sql("SELECT id FROM t").await.unwrap() {
            SqlOutcome::Rows { rows, .. } => assert_eq!(rows, vec![vec![Value::Int(1)]]),
            other => panic!("expected rows, got {other:?}"),
        }

        db.unregister_pending_group(7);
        db.execute_sql("TRUNCATE TABLE t").await.unwrap();
        match db.execute_sql("SELECT id FROM t").await.unwrap() {
            SqlOutcome::Rows { rows, .. } => assert!(rows.is_empty(), "table must be truncated"),
            other => panic!("expected rows, got {other:?}"),
        }
        db.close().await.unwrap();
    }

    /// MS70 T2（R5/S8）：`close` 传播两阶段错误——checkpoint 与 shutdown
    /// 均失败时返回 `CloseFailed`（含两原因）；仅 shutdown 失败时直接返回
    /// 该 WAL 错误。
    #[tokio::test]
    async fn shutdown_failure_is_propagated_by_close() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.db");
        {
            let db = Database::open(&path).await.unwrap();
            db.execute_sql("CREATE TABLE t (id INT)").await.unwrap();
            db.close().await.unwrap();
        }

        let db = Database::open(&path).await.unwrap();
        let wal = db.wal_buffer.clone().unwrap();
        wal.quiesce_for_checkpoint().await;
        wal.append(WalRecord::BeginTxn { tx_id: 555 }).await;
        db.register_pending_group(7);
        db.arm_io_failure(IoFailPoint::WalFsync);
        let wal_path = path.with_extension("wal");
        let wal_len_before = std::fs::metadata(&wal_path).unwrap().len();

        let err = db
            .close()
            .await
            .expect_err("close must combine checkpoint and shutdown failures");
        match &err {
            StorageError::CloseFailed {
                checkpoint,
                shutdown,
            } => {
                assert!(
                    checkpoint.contains("pending"),
                    "checkpoint reason must name pending groups: {checkpoint}"
                );
                assert!(
                    shutdown.contains("injected io failure (wal fsync)"),
                    "shutdown reason must name the injected failure: {shutdown}"
                );
            }
            other => panic!("expected CloseFailed, got {other:?}"),
        }
        assert_eq!(err.sqlstate(), None);
        assert_eq!(
            std::fs::metadata(&wal_path).unwrap().len(),
            wal_len_before,
            "failed close must not truncate the WAL"
        );
        assert!(
            wal.shutdown().await.is_err(),
            "failed shutdown must remain sticky on repeat"
        );
        db.unregister_pending_group(7);

        // 仅 shutdown 失败：checkpoint 侧成功（无 manager 的零工作路径），
        // close 直接返回 WAL 错误而不是 CloseFailed。
        let dir2 = tempfile::tempdir().unwrap();
        let path2 = dir2.path().join("t.db");
        let mut db2 = Database::open(&path2).await.unwrap();
        db2.execute_sql("CREATE TABLE t (id INT)").await.unwrap();
        let wal2 = db2.wal_buffer.clone().unwrap();
        wal2.quiesce_for_checkpoint().await;
        wal2.append(WalRecord::BeginTxn { tx_id: 556 }).await;
        db2.arm_io_failure(IoFailPoint::WalFsync);
        db2.checkpoint_manager = None;
        let err2 = db2
            .close()
            .await
            .expect_err("shutdown failure must propagate through close");
        assert!(
            matches!(err2, StorageError::WalError(_)),
            "shutdown-only failure must surface as WAL error, got {err2:?}"
        );
        assert!(
            err2.to_string()
                .contains("injected io failure (wal fsync)"),
            "shutdown-only error must name the injected failure: {err2}"
        );
        assert_eq!(err2.sqlstate(), None);
    }

    /// MS70 T2（R5）：组收敛等待超时返回未收敛 tx id（按 roster 稳定顺序），
    /// 全员收敛返回 Resolved。
    #[tokio::test]
    async fn wait_group_members_resolved_times_out_with_unresolved_ids() {
        let db = Arc::new(Database::open_in_memory().await.unwrap());
        let tx1 = db.begin().await.unwrap();
        let tx2 = db.begin().await.unwrap();
        let members = vec![
            GroupMember {
                db: db.clone(),
                tx_id: tx1.id(),
            },
            GroupMember {
                db: db.clone(),
                tx_id: tx2.id(),
            },
        ];

        let outcome =
            wait_group_members_resolved(&members, std::time::Duration::ZERO).await;
        assert_eq!(
            outcome,
            GroupWaitOutcome::TimedOut {
                unresolved_tx_ids: vec![tx1.id(), tx2.id()],
            },
            "timeout must report unresolved ids in roster order"
        );

        db.rollback(tx1).await.unwrap();
        let outcome =
            wait_group_members_resolved(&members, std::time::Duration::ZERO).await;
        assert_eq!(
            outcome,
            GroupWaitOutcome::TimedOut {
                unresolved_tx_ids: vec![tx2.id()],
            }
        );

        db.rollback(tx2).await.unwrap();
        let outcome =
            wait_group_members_resolved(&members, std::time::Duration::from_millis(100))
                .await;
        assert_eq!(outcome, GroupWaitOutcome::Resolved);
    }
    /// MS70 T6（ISS88）：组提交成员本地提交失败时该成员写闸门保持（不提前
    /// 释放/不写 AbortTxn）；已收敛主成员闸门释放。
    #[tokio::test]
    async fn group_commit_member_failure_keeps_failed_member_gate() {
        use crate::transaction::group_window::arm_group_prepare_window;
        let dir = tempfile::tempdir().unwrap();
        let main_path = dir.path().join("main.db");
        let other_path = dir.path().join("other.db");
        let main = Database::open_with_lock_wait(
            &main_path,
            IsolationLevel::RepeatableRead,
            None,
            Some(std::time::Duration::ZERO),
        )
        .await
        .unwrap();
        let other = Arc::new(
            Database::open_with_lock_wait(
                &other_path,
                IsolationLevel::RepeatableRead,
                None,
                Some(std::time::Duration::ZERO),
            )
            .await
            .unwrap(),
        );
        main.execute_sql("CREATE TABLE t (id INT PRIMARY KEY)")
            .await
            .unwrap();
        other
            .execute_sql("CREATE TABLE u (id INT PRIMARY KEY)")
            .await
            .unwrap();
        main.checkpoint().await.unwrap();
        other.checkpoint().await.unwrap();

        let main_tx = main.begin().await.unwrap();
        let main_tx_id = main_tx.id();
        main.execute_in_tx("INSERT INTO t VALUES (1)", &main_tx)
            .await
            .unwrap();
        let mut part_tx = other.begin().await.unwrap();
        let part_tx_id = part_tx.id();
        other
            .execute_in_tx("INSERT INTO u VALUES (5)", &part_tx)
            .await
            .unwrap();
        part_tx.disarm();
        drop(part_tx);
        main.register_in_tx_participant(main_tx_id, other.clone(), part_tx_id);

        let gate = arm_group_prepare_window(&main_path);
        let committer = main.clone();
        let handle = tokio::spawn(async move { committer.commit(main_tx).await });
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while !gate.reached() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("group prepare window must be reached");
        other.arm_io_failure(IoFailPoint::WalFsync);
        gate.release();
        let outcome = tokio::time::timeout(std::time::Duration::from_secs(10), handle)
            .await
            .expect("group wait must finish within production timeout")
            .expect("commit task must not panic")
            .expect("durable group decision must yield a structured outcome");
        match outcome {
            CommitOutcome::CommittedLocalPending { unresolved_tx_ids } => {
                assert_eq!(unresolved_tx_ids, vec![part_tx_id]);
            }
            other_outcome => panic!("expected CommittedLocalPending, got {other_outcome:?}"),
        }
        assert!(
            !main.tx_write_gate_held(main_tx_id),
            "converged primary gate must be released after successful member commit"
        );
        assert!(
            other
                .transaction_manager
                .active_transactions()
                .await
                .contains(&part_tx_id),
            "failed participant tx must remain active/pending"
        );
        assert!(
            other.tx_write_gate_held(part_tx_id),
            "failed participant member must keep its write gate"
        );
    }

    /// MS70 T6（ISS88）：回滚中止清理失败（缺失表元数据/槽不可读）时主库写
    /// 闸门保持；修复版本账目后下一次触发点重试成功才释放，无残闸。
    #[tokio::test]
    async fn rollback_abort_failure_keeps_write_gate_until_retry_succeeds() {
        use crate::storage::RowId;
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open_with_lock_wait(
            &dir.path().join("rollback_fail.db"),
            IsolationLevel::RepeatableRead,
            None,
            Some(std::time::Duration::ZERO),
        )
        .await
        .unwrap();
        db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY)")
            .await
            .unwrap();
        db.execute_sql("CREATE TABLE s (id INT PRIMARY KEY)")
            .await
            .unwrap();
        db.checkpoint().await.unwrap();

        let tx = db.begin().await.unwrap();
        let tx_id = tx.id();
        db.execute_in_tx("INSERT INTO t VALUES (1)", &tx)
            .await
            .unwrap();
        let meta = db.table_manager.get_table("t").await.unwrap();
        let bad_rid = RowId::new(meta.data_page_head.0 as u32, 60_000);
        db.transaction_manager
            .record_version(tx_id, "t", bad_rid)
            .await;

        let err = db
            .rollback(tx)
            .await
            .expect_err("abort cleanup must fail on an unreadable version slot");
        assert!(
            err.to_string().contains("slot not found"),
            "expected slot-not-found cleanup failure, got {err}"
        );
        assert!(
            db.transaction_manager
                .active_transactions()
                .await
                .contains(&tx_id),
            "failed rollback cleanup must keep the transaction active"
        );
        assert!(
            db.tx_write_gate_held(tx_id),
            "failed rollback cleanup must keep the write gate"
        );

        // 修复版本账目后，下一次触发点回收重试成功并释放闸门。
        db.transaction_manager
            .discard_tx_version_tables(tx_id, &["t".to_string()])
            .await;
        let trigger = db.begin().await.unwrap();
        assert!(!db
            .transaction_manager
            .active_transactions()
            .await
            .contains(&tx_id));
        assert!(
            !db.tx_write_gate_held(tx_id),
            "retry cleanup success must release the write gate"
        );
        db.rollback(trigger).await.unwrap();
        db.execute_sql("INSERT INTO s VALUES (1)").await.unwrap();
        match db.execute_sql("SELECT id FROM t").await.unwrap() {
            SqlOutcome::Rows { rows, .. } => assert!(rows.is_empty()),
            other => panic!("expected rows, got {other:?}"),
        }
        db.close().await.unwrap();
    }

    /// MS70 T6（ISS88）：被放弃事务回收 abort 清理失败时保留登记与写闸门；
    /// 下一次触发点重试成功才释放，零预算新写成功。
    #[tokio::test]
    async fn reclaim_abort_failure_keeps_write_gate_until_retry_succeeds() {
        use crate::storage::RowId;
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open_with_lock_wait(
            &dir.path().join("reclaim_fail.db"),
            IsolationLevel::RepeatableRead,
            None,
            Some(std::time::Duration::ZERO),
        )
        .await
        .unwrap();
        db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY)")
            .await
            .unwrap();
        db.execute_sql("CREATE TABLE s (id INT PRIMARY KEY)")
            .await
            .unwrap();
        db.checkpoint().await.unwrap();

        let tx = db.begin().await.unwrap();
        let tx_id = tx.id();
        db.execute_in_tx("INSERT INTO t VALUES (1)", &tx)
            .await
            .unwrap();
        let meta = db.table_manager.get_table("t").await.unwrap();
        let bad_rid = RowId::new(meta.data_page_head.0 as u32, 60_000);
        db.transaction_manager
            .record_version(tx_id, "t", bad_rid)
            .await;
        drop(tx);

        let err = match db.begin().await {
            Ok(_) => panic!("reclaim abort cleanup failure must surface"),
            Err(e) => e,
        };
        assert!(
            err.to_string().contains("slot not found"),
            "expected slot-not-found reclaim failure, got {err}"
        );
        assert!(
            db.transaction_manager
                .active_transactions()
                .await
                .contains(&tx_id),
            "failed reclaim must keep the transaction active"
        );
        assert!(
            db.tx_write_gate_held(tx_id),
            "failed reclaim must keep the write gate"
        );

        db.transaction_manager
            .discard_tx_version_tables(tx_id, &["t".to_string()])
            .await;
        let trigger = db.begin().await.unwrap();
        assert!(!db
            .transaction_manager
            .active_transactions()
            .await
            .contains(&tx_id));
        assert!(
            !db.tx_write_gate_held(tx_id),
            "retry reclaim success must release the write gate"
        );
        db.rollback(trigger).await.unwrap();
        db.execute_sql("INSERT INTO s VALUES (1)").await.unwrap();
        match db.execute_sql("SELECT id FROM t").await.unwrap() {
            SqlOutcome::Rows { rows, .. } => assert!(rows.is_empty()),
            other => panic!("expected rows, got {other:?}"),
        }
        db.close().await.unwrap();
    }

    /// MS70 T6（ISS88）：提交确定失败且本地中止清理失败时保留写闸门与可重试
    /// 登记；修复账目后重试清理成功释放闸门、活跃集清空。
    #[tokio::test]
    async fn commit_failure_cleanup_failure_keeps_write_gate_until_retry_succeeds() {
        use crate::storage::RowId;
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open_with_lock_wait(
            &dir.path().join("commit_cleanup_fail.db"),
            IsolationLevel::RepeatableRead,
            None,
            Some(std::time::Duration::ZERO),
        )
        .await
        .unwrap();
        db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY)")
            .await
            .unwrap();
        db.checkpoint().await.unwrap();

        let tx = db.begin().await.unwrap();
        let tx_id = tx.id();
        db.execute_in_tx("INSERT INTO t VALUES (1)", &tx)
            .await
            .unwrap();
        let meta = db.table_manager.get_table("t").await.unwrap();
        let bad_rid = RowId::new(meta.data_page_head.0 as u32, 60_000);
        db.transaction_manager
            .record_version(tx_id, "t", bad_rid)
            .await;

        db.arm_io_failure(IoFailPoint::WalFsync);
        let err = db
            .commit(tx)
            .await
            .expect_err("known WAL failure with failing cleanup must return an error");
        assert!(
            err.to_string().contains("local abort cleanup failed"),
            "expected cleanup failure classification, got {err}"
        );
        assert!(
            db.transaction_manager
                .active_transactions()
                .await
                .contains(&tx_id),
            "cleanup failure must keep the transaction active"
        );
        assert!(
            db.tx_write_gate_held(tx_id),
            "cleanup failure must keep the write gate"
        );

        db.transaction_manager
            .discard_tx_version_tables(tx_id, &["t".to_string()])
            .await;
        db.reclaim_abandoned_implicit_transactions()
            .await
            .unwrap();
        assert!(!db
            .transaction_manager
            .active_transactions()
            .await
            .contains(&tx_id));
        assert!(
            !db.tx_write_gate_held(tx_id),
            "retry cleanup success must release the write gate"
        );
    }

    /// MS70 T6 修复（F2）：多文件回滚中参与库 abort 清理失败（不可读 RowId）
    /// 后保留闸门与可重试登记；后续触发点重试清理成功释放闸门，零预算写
    /// 恢复，崩溃重开与运行期结论一致。
    #[tokio::test]
    async fn rollback_participant_abort_failure_keeps_retryable_reclaim_until_success() {
        use crate::parser::parse_sql;
        use crate::pipeline::{
            execute_stage_in_tx_routed, plan_stage_routed, AttachRoute, RoutedTables,
        };
        use crate::storage::RowId;
        let dir = tempfile::tempdir().unwrap();
        let main_path = dir.path().join("main.db");
        let other_path = dir.path().join("other.db");
        let main = Database::open_with_lock_wait(
            &main_path,
            IsolationLevel::RepeatableRead,
            None,
            Some(std::time::Duration::ZERO),
        )
        .await
        .unwrap();
        let other = Arc::new(
            Database::open_with_lock_wait(
                &other_path,
                IsolationLevel::RepeatableRead,
                None,
                Some(std::time::Duration::ZERO),
            )
            .await
            .unwrap(),
        );
        main.execute_sql("CREATE TABLE t (id INT PRIMARY KEY)")
            .await
            .unwrap();
        other
            .execute_sql("CREATE TABLE u (id INT PRIMARY KEY)")
            .await
            .unwrap();
        main.checkpoint().await.unwrap();
        other.checkpoint().await.unwrap();
        let mut dbs = HashMap::new();
        dbs.insert("o".to_string(), other.clone());
        let route = AttachRoute::new(dbs);

        let tx = main.begin().await.unwrap();
        let main_tx_id = tx.id();
        main.execute_in_tx("INSERT INTO t VALUES (1)", &tx)
            .await
            .unwrap();
        let sql = "INSERT INTO o.u VALUES (5)";
        let stmts = parse_sql(sql).expect("parse routed sql");
        let stmt = stmts.first().expect("one statement");
        let mut routed = RoutedTables::new();
        let plan = plan_stage_routed(&main, sql, stmt, Some(&route), &mut routed)
            .await
            .unwrap();
        execute_stage_in_tx_routed(&main, plan, main_tx_id, &routed)
            .await
            .unwrap();
        let part_tx_id = other
            .transaction_manager
            .active_transactions()
            .await
            .into_iter()
            .next()
            .expect("participant active");
        let meta = other.table_manager.get_table("u").await.unwrap();
        let bad_rid = RowId::new(meta.data_page_head.0 as u32, 60_000);
        drop(meta);
        other
            .transaction_manager
            .record_version(part_tx_id, "u", bad_rid)
            .await;

        main.rollback(tx)
            .await
            .expect("main rollback must keep reporting Ok on participant abort failure");
        assert!(
            other
                .transaction_manager
                .active_transactions()
                .await
                .contains(&part_tx_id),
            "failed participant abort must keep the transaction active for retry"
        );
        assert!(
            other.tx_write_gate_held(part_tx_id),
            "failed participant abort must keep its write gate until cleanup succeeds"
        );

        // 修复参与库版本账目后，下一个触发点（begin）必须能重试回收成功。
        other
            .transaction_manager
            .discard_tx_version_tables(part_tx_id, &["u".to_string()])
            .await;
        let trigger = other.begin().await.expect("retry reclaim must succeed at next trigger");
        assert!(
            !other
                .transaction_manager
                .active_transactions()
                .await
                .contains(&part_tx_id),
            "retry success must clear the failed participant transaction"
        );
        assert!(
            !other.tx_write_gate_held(part_tx_id),
            "retry success must release the participant write gate"
        );
        other.rollback(trigger).await.unwrap();

        // 零预算写不再被残闸阻塞；未提交的参与者行不生效。
        other
            .execute_sql("INSERT INTO u VALUES (9)")
            .await
            .expect("zero-budget write must succeed after participant retry cleanup");
        match other.execute_sql("SELECT id FROM u ORDER BY id").await.unwrap() {
            SqlOutcome::Rows { rows, .. } => assert_eq!(rows, vec![vec![Value::Int(9)]]),
            other => panic!("expected rows, got {other:?}"),
        }
        match main.execute_sql("SELECT id FROM t").await.unwrap() {
            SqlOutcome::Rows { rows, .. } => assert!(rows.is_empty()),
            other => panic!("expected rows, got {other:?}"),
        }

        main.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
        other.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
        drop(routed);
        drop(route);
        drop(other);
        drop(main);
        let main_re = Database::open(&main_path).await.unwrap();
        let other_re = Database::open(&other_path).await.unwrap();
        match main_re.execute_sql("SELECT id FROM t").await.unwrap() {
            SqlOutcome::Rows { rows, .. } => assert!(rows.is_empty()),
            other => panic!("expected rows, got {other:?}"),
        }
        match other_re.execute_sql("SELECT id FROM u ORDER BY id").await.unwrap() {
            SqlOutcome::Rows { rows, .. } => assert_eq!(rows, vec![vec![Value::Int(9)]]),
            other => panic!("expected rows, got {other:?}"),
        }
        main_re.close().await.unwrap();
        other_re.close().await.unwrap();
    }

    /// MS70 T6 修复（F3）：路由到附加目标的 auto-commit DML 在提交点前取消
    /// 后，主库语句级写闸门不得困在目标库表中：主库回收触发点驱动关联库
    /// 回收并释放两库闸门，零预算后续写成功且无残闸。
    #[tokio::test]
    async fn routed_auto_commit_cancel_before_durable_reclaims_main_write_gate() {
        use crate::parser::parse_sql;
        use crate::pipeline::{execute_stage_routed, plan_stage_routed, AttachRoute, RoutedTables};
        use crate::transaction::commit_window::arm_commit_before_durable;
        let dir = tempfile::tempdir().unwrap();
        let main_path = dir.path().join("main.db");
        let other_path = dir.path().join("other.db");
        let main = Database::open_with_lock_wait(
            &main_path,
            IsolationLevel::RepeatableRead,
            None,
            Some(std::time::Duration::ZERO),
        )
        .await
        .unwrap();
        let other = Arc::new(
            Database::open_with_lock_wait(
                &other_path,
                IsolationLevel::RepeatableRead,
                None,
                Some(std::time::Duration::ZERO),
            )
            .await
            .unwrap(),
        );
        main.execute_sql("CREATE TABLE t (id INT PRIMARY KEY)")
            .await
            .unwrap();
        other
            .execute_sql("CREATE TABLE u (id INT PRIMARY KEY)")
            .await
            .unwrap();
        main.checkpoint().await.unwrap();
        other.checkpoint().await.unwrap();
        let mut dbs = HashMap::new();
        dbs.insert("o".to_string(), other.clone());
        let route = AttachRoute::new(dbs);

        let sql = "INSERT INTO o.u VALUES (5)";
        let stmts = parse_sql(sql).expect("parse routed sql");
        let stmt = stmts.first().expect("one statement");
        let mut routed = RoutedTables::new();
        let plan = plan_stage_routed(&main, sql, stmt, Some(&route), &mut routed)
            .await
            .unwrap();

        let gate = arm_commit_before_durable(&other_path);
        let runner = main.clone();
        let routed_task = routed.clone();
        let handle = tokio::spawn(async move { execute_stage_routed(&runner, plan, &routed_task).await });
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while !gate.reached() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("routed BEFORE_DURABLE window must be reached");
        handle.abort();
        let _ = handle.await;

        assert!(
            main.transaction_manager
                .active_transactions()
                .await
                .is_empty(),
            "main library must hold no active transaction after routed cancel"
        );
        assert_eq!(
            other.transaction_manager.active_transactions().await.len(),
            1,
            "attached target keeps the abandoned implicit transaction until reclaim"
        );

        // 主库回收触发点必须可达目标库（清理目标事务并释放主库/目标库闸门）。
        main.reclaim_abandoned_implicit_transactions()
            .await
            .unwrap();
        assert!(
            main.transaction_manager
                .active_transactions()
                .await
                .is_empty(),
            "main active set must stay empty after reclaim"
        );
        assert!(
            other
                .transaction_manager
                .active_transactions()
                .await
                .is_empty(),
            "main reclaim must reach the attached target and clear its transaction"
        );

        // 零预算写不再 DatabaseLocked（主库与目标库闸门均已释放）。
        main.execute_sql("INSERT INTO t VALUES (1)")
            .await
            .expect("zero-budget main write must succeed after routed cancel reclaim");
        main.execute_sql("INSERT INTO t VALUES (2)")
            .await
            .expect("second zero-budget main write must prove no residual gate");
        other
            .execute_sql("INSERT INTO u VALUES (9)")
            .await
            .expect("zero-budget target write must succeed after routed cancel reclaim");
        other
            .execute_sql("INSERT INTO u VALUES (10)")
            .await
            .expect("second zero-budget target write must prove no residual gate");
        match main.execute_sql("SELECT id FROM t ORDER BY id").await.unwrap() {
            SqlOutcome::Rows { rows, .. } => {
                assert_eq!(rows, vec![vec![Value::Int(1)], vec![Value::Int(2)]])
            }
            other => panic!("expected rows, got {other:?}"),
        }
        match other.execute_sql("SELECT id FROM u ORDER BY id").await.unwrap() {
            SqlOutcome::Rows { rows, .. } => {
                assert_eq!(rows, vec![vec![Value::Int(9)], vec![Value::Int(10)]])
            }
            other => panic!("expected rows, got {other:?}"),
        }

        main.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
        other.wal_buffer.as_ref().unwrap().shutdown().await.unwrap();
        drop(routed);
        drop(route);
        drop(other);
        drop(main);
        let main_re = Database::open(&main_path).await.unwrap();
        let other_re = Database::open(&other_path).await.unwrap();
        match main_re.execute_sql("SELECT id FROM t ORDER BY id").await.unwrap() {
            SqlOutcome::Rows { rows, .. } => {
                assert_eq!(rows, vec![vec![Value::Int(1)], vec![Value::Int(2)]])
            }
            other => panic!("expected rows, got {other:?}"),
        }
        match other_re.execute_sql("SELECT id FROM u ORDER BY id").await.unwrap() {
            SqlOutcome::Rows { rows, .. } => {
                assert_eq!(rows, vec![vec![Value::Int(9)], vec![Value::Int(10)]])
            }
            other => panic!("expected rows, got {other:?}"),
        }
        main_re.close().await.unwrap();
        other_re.close().await.unwrap();
    }

}
