//! WAL 内存缓冲 + Group Commit 策略
//!
//! 将 WAL 记录先写入内存缓冲，满足以下条件之一时批量刷盘：
//! - 缓冲区满（capacity 条记录）
//! - commit 请求（append_and_wait_checked 触发）
//! - 定时器到期（flush_interval_ms）；`quiesce_for_checkpoint` 期间定时器不写未达容量的记录
//! - shutdown 时强制刷盘
//!
//! 同一时刻只有一个刷盘执行 `write_batch`。`notified().await` 和暂停等待都不持有刷盘闸门。

use super::record::{WalError, WalRecord};
use super::writer::WalWriter;
use crate::diagnostics::{Category, WaitSlot};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::sync::{Mutex, Notify};
use tokio::task::JoinHandle;
use tokio::time;

/// 等待 flush 确认的登记项：通知句柄 + 诊断归属。
///
/// 诊断部分只在采集打开时存在：登记发生在语句任务内，句柄与阶段 id 随
/// 等待者进入等待表，刷盘任务只回写 Io 与 Schedule（不解释语义）。
struct CommitWaiter {
    /// 提交被刷盘释放后唤醒本等待者。
    notify: Arc<Notify>,
    /// 本等待者所属语句的等待槽（采集关闭时为空）。
    slot: Option<WaitSlot>,
    /// 登记时最内层 open 阶段的 id（`None` = 语句根）。
    stage_id: Option<u64>,
    /// 通知刷盘的时刻（Schedule 的起点）。
    notified_at: Instant,
    /// 通知时刷盘循环是否在空等（正忙时 Schedule 记 0）。
    flush_was_idle: bool,
    /// T5（change ms60-cross-file-commit Iteration 001 / Cycle 000）：检查
    /// 等待者的结果槽——刷盘按本次 `write_batch` 的实际结果回写（先回写、
    /// 后唤醒）。MS70 T1（ISS90）：普通/检查等待统一，所有等待者均带结果槽。
    result: WaitResultSlot,
}

/// 等待者的结果槽（T5/MS70 T1）：刷盘回写本次 `write_batch` 的实际结果，等待者
/// 唤醒后取走。
type WaitResultSlot = Arc<std::sync::Mutex<Option<Result<(), WalError>>>>;

/// WAL 内存缓冲 + Group Commit
pub struct WALBuffer {
    /// (lsn, record) 无界通道的发送端
    records_tx: UnboundedSender<(u64, WalRecord)>,
    /// (lsn, record) 无界通道的接收端。锁只包住 `len` 或 `try_recv`。
    records_rx: std::sync::Mutex<UnboundedReceiver<(u64, WalRecord)>>,
    /// LSN 分配器（单调递增）
    current_lsn: AtomicU64,
    /// 持久化写入器
    wal_writer: Arc<WalWriter>,
    /// 通知后台 task 刷盘
    flush_notify: Notify,
    /// 待提交事务号的发送端
    pending_tx: UnboundedSender<u64>,
    /// 待提交事务号的接收端。锁只包住 `len` 或 `try_recv`。
    pending_rx: std::sync::Mutex<UnboundedReceiver<u64>>,
    /// tx_id -> 等待者（通知句柄 + 诊断归属）。短同步临界区（不跨 .await）以保证
    /// 「记录入队 + 等待者登记」可在一个不中断的临界区内完成。
    commit_waiters: std::sync::Mutex<HashMap<u64, CommitWaiter>>,
    /// 关闭标志。为真后后台循环退出，且不再 spawn。
    shutdown: AtomicBool,
    /// 暂停标志。为真时后台循环不刷盘，直到恢复或停止。
    paused: AtomicBool,
    /// 把「取走缓冲、write_batch、唤醒已取走的等待者」串成一次刷盘。
    flush_gate: Mutex<()>,
    /// 会话闸门。本模块的刷盘、暂停、恢复、停止和追加都不获取它；
    /// checkpoint/backup 与提交等待在外部获取它。
    #[allow(dead_code)]
    session_gate: Arc<Mutex<()>>,
    /// 暂停、恢复或停止时唤醒后台循环和容量刷盘等待。
    state_notify: Notify,
    /// 刷盘循环是否正停在 select 上空等（正忙时通知不产生调度等待）。
    flush_loop_idle: AtomicBool,
    /// 缓冲区容量
    capacity: usize,
    /// 定时刷盘间隔（毫秒）
    flush_interval_ms: u64,
    /// 后台 task handle（使用 std::sync::Mutex，因为 start_flush_loop 在 tokio runtime 内调用）
    flush_handle: std::sync::Mutex<Option<JoinHandle<()>>>,
    /// T1（ISS90）：粘性首错——任意刷盘失败后保留，后续入队/等待立即失败。
    /// 短临界区只做读写，不跨 `.await`（M13）。
    fatal_error: std::sync::Mutex<Option<WalError>>,
}

impl WALBuffer {
    /// 创建 WALBuffer
    pub fn new(wal_writer: Arc<WalWriter>, capacity: usize, flush_interval_ms: u64) -> Self {
        let (records_tx, records_rx) = tokio::sync::mpsc::unbounded_channel();
        let (pending_tx, pending_rx) = tokio::sync::mpsc::unbounded_channel();
        Self {
            records_tx,
            records_rx: std::sync::Mutex::new(records_rx),
            current_lsn: AtomicU64::new(1),
            wal_writer,
            flush_notify: Notify::new(),
            pending_tx,
            pending_rx: std::sync::Mutex::new(pending_rx),
            commit_waiters: std::sync::Mutex::new(HashMap::new()),
            shutdown: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            flush_gate: Mutex::new(()),
            session_gate: Arc::new(Mutex::new(())),
            state_notify: Notify::new(),
            flush_loop_idle: AtomicBool::new(false),
            capacity,
            flush_interval_ms,
            flush_handle: std::sync::Mutex::new(None),
            fatal_error: std::sync::Mutex::new(None),
        }
    }

    /// T1（ISS90）：粘性失败查询——首次刷盘失败后保留，后续入队/等待拒绝。
    pub(crate) fn fatal_error(&self) -> Option<WalError> {
        self.fatal_error.lock().unwrap().clone()
    }

    fn is_failed(&self) -> bool {
        self.fatal_error.lock().unwrap().is_some()
    }

    fn record_fatal(&self, error: &WalError) {
        let mut slot = self.fatal_error.lock().unwrap();
        if slot.is_none() {
            *slot = Some(error.clone());
        }
    }

    /// 会话闸门的共享引用。调用方在外部持有它时，本模块的刷盘路径不能再获取它。
    /// checkpoint/backup 与提交等待均通过此口持有会话闸门。
    #[allow(dead_code)]
    pub(crate) fn session_gate(&self) -> &Mutex<()> {
        self.session_gate.as_ref()
    }

    /// 终局任务需要持有的会话闸门 guard（owned：可随终局任务移入独立 task）。
    pub(crate) fn session_gate_owned(&self) -> Arc<Mutex<()>> {
        self.session_gate.clone()
    }

    /// 本缓冲的 WAL 文件路径（测试支撑的路径键，与数据库路径同源；
    /// 仅测试构建的提交暂停点读取）。
    #[cfg(test)]
    pub(crate) fn wal_path(&self) -> &std::path::Path {
        self.wal_writer.wal_path()
    }

    /// 测试用：当前已登记且尚未被刷盘取走的等待者键（排序）。
    #[cfg(test)]
    pub(crate) fn pending_commit_waiters_for_test(&self) -> Vec<u64> {
        let mut keys: Vec<u64> = self
            .commit_waiters
            .lock()
            .unwrap()
            .keys()
            .copied()
            .collect();
        keys.sort_unstable();
        keys
    }

    /// 追加 WAL 记录到内存缓冲，返回分配的 LSN
    ///
    /// 如果缓冲区满（达到 capacity），在暂停结束后刷盘。暂停期间不持有刷盘闸门。
    pub async fn append(&self, record: WalRecord) -> u64 {
        let lsn = self.current_lsn.fetch_add(1, Ordering::SeqCst);
        // T1（ISS90）：粘性失败后拒绝入队——不再向通道追加新记录。
        if self.is_failed() {
            return lsn;
        }
        self.records_tx.send((lsn, record)).unwrap();

        let should_flush = {
            let rx = self.records_rx.lock().unwrap();
            rx.len() >= self.capacity
        };

        if should_flush {
            self.flush_after_pause().await;
        }

        lsn
    }

    /// 检查等待：追加 `record` 并等待承载它的那次刷盘，按本次
    /// `write_batch` 的实际结果返回 `Ok`/`Err`（整批丢弃/失败时得 `Err`，
    /// 不悬挂、不假 `Ok`）。`wait_key` 是等待者登记键（与 `commit_waiters`
    /// 键空间同构，调用方用当次事务 id）。
    ///
    /// MS70 T1（ISS90）：统一普通/检查等待双轨——记录入队与等待者登记在
    /// 同一 `flush_gate` 临界区内完成（二者对刷盘原子）；所有等待者带结果
    /// 槽，刷盘先回写、后唤醒；粘性失败后直接返回首错且不再入队。
    pub async fn append_and_wait_checked(
        &self,
        record: WalRecord,
        wait_key: u64,
    ) -> Result<(), WalError> {
        let prepared = self.enqueue_commit_checked(record, wait_key).await?;
        prepared.wait(self).await
    }

    /// 提交点的原子段：记录入队 + 等待者登记（同一 `flush_gate` 临界区内；
    /// 入队之后直到返回 `PreparedCommit` 没有 await 点，取消只能发生在入队前）。
    pub(crate) async fn enqueue_commit_checked(
        &self,
        record: WalRecord,
        wait_key: u64,
    ) -> Result<PreparedCommit, WalError> {
        // 采集关闭时为 `None`——不建立归属，也不计时（同构）。
        let (slot, stage_id) = match crate::diagnostics::current_wait_slot() {
            Some((slot, stage_id)) => (Some(slot), stage_id),
            None => (None, None),
        };
        let gate_start = crate::diagnostics::wait_timing_start();
        let result_cell = Arc::new(std::sync::Mutex::new(None));
        let (notify, needs_shutdown_flush, queue_start) = {
            let _gate = self.flush_gate.lock().await;
            if let Some(start) = gate_start {
                crate::diagnostics::record_wait(Category::Lock, start.elapsed());
            }
            // T1（ISS90）：粘性失败——立即返回首错，不入队不登记。
            if let Some(sticky) = self.fatal_error() {
                return Err(sticky);
            }
            // 容量前置刷盘（与 `append` 的容量触发同义，闸内直接执行；暂停
            // 时跳过——记录与等待者随恢复后的刷盘同批承载，同批即同结果）。
            let should_flush = {
                let rx = self.records_rx.lock().unwrap();
                rx.len() >= self.capacity
            };
            if should_flush
                && !self.paused.load(Ordering::SeqCst)
                && !self.shutdown.load(Ordering::SeqCst)
            {
                if let Err(e) = self.flush_locked().await {
                    return Err(e);
                }
            }
            if let Some(sticky) = self.fatal_error() {
                return Err(sticky);
            }
            // 记录直接入队（绕过 `append` 的容量触发——已在闸内处理；
            // unbounded 通道，容量只是刷盘启发式）。LSN 分配与 `append`
            // 同型（flush_locked 按文件偏移重算，逻辑 LSN 仅占位）。
            let lsn = self.current_lsn.fetch_add(1, Ordering::SeqCst);
            self.records_tx.send((lsn, record)).unwrap();
            let notify = Arc::new(Notify::new());
            let notified_at = Instant::now();
            // Queue 等待起点在提交点（入队/交接处）捕获；采集关闭无等待槽
            // 时不取，子任务不能等到被调度后再取起点（Notify permit 已存
            // 时 elapsed≈0 会饱和为 0）。
            let queue_start = slot.as_ref().map(|_| notified_at);
            let flush_was_idle = self.flush_loop_idle.load(Ordering::SeqCst);
            {
                let mut waiters = self.commit_waiters.lock().unwrap();
                waiters.insert(
                    wait_key,
                    CommitWaiter {
                        notify: notify.clone(),
                        slot: slot.clone(),
                        stage_id,
                        notified_at,
                        flush_was_idle,
                        result: Arc::clone(&result_cell),
                    },
                );
            }
            self.pending_tx.send(wait_key).unwrap();
            let needs_shutdown_flush = self.shutdown.load(Ordering::SeqCst);
            (notify, needs_shutdown_flush, queue_start)
        };

        if !needs_shutdown_flush {
            self.flush_notify.notify_one();
        }

        Ok(PreparedCommit {
            notify,
            result: result_cell,
            slot,
            stage_id,
            queue_start,
            needs_shutdown_flush,
        })
    }

    /// 启动后台刷盘 task
    pub fn start_flush_loop(self: &Arc<Self>) {
        let mut guard = self.flush_handle.lock().unwrap();
        if self.shutdown.load(Ordering::SeqCst) {
            return;
        }
        let this_for_spawn = self.clone();
        let handle = tokio::spawn(async move {
            this_for_spawn.flush_loop().await;
        });
        *guard = Some(handle);
    }

    /// 后台刷盘循环
    async fn flush_loop(&self) {
        let interval = time::Duration::from_millis(self.flush_interval_ms);

        loop {
            if self.shutdown.load(Ordering::SeqCst) || self.is_failed() {
                break;
            }
            if self.paused.load(Ordering::SeqCst) {
                self.wait_until_flush_allowed().await;
                continue;
            }

            self.flush_loop_idle.store(true, Ordering::SeqCst);
            tokio::select! {
                _ = self.flush_notify.notified() => {}
                _ = self.state_notify.notified() => {}
                _ = time::sleep(interval) => {}
            }
            self.flush_loop_idle.store(false, Ordering::SeqCst);

            if self.shutdown.load(Ordering::SeqCst) {
                break;
            }

            let _gate = self.flush_gate.lock().await;
            if self.shutdown.load(Ordering::SeqCst) {
                break;
            }
            if self.paused.load(Ordering::SeqCst) {
                continue;
            }
            if self.flush_locked().await.is_err() {
                break;
            }
        }
    }

    /// 执行一次刷盘：
    /// 1. take 缓冲区所有记录
    /// 2. 计算基于文件偏移量的 LSN → write_batch + fsync 到磁盘
    /// 3. 通知等待中的 commit 事务
    pub async fn do_flush(&self) {
        let _gate = self.flush_gate.lock().await;
        let _ = self.flush_locked().await;
    }

    /// 先刷出当前缓冲，再让定时器停在可被恢复或停止唤醒的位置。
    ///
    /// 已经停止时直接返回，不启动新任务。checkpoint 尚未调用。
    #[allow(dead_code)]
    pub(crate) async fn quiesce_for_checkpoint(&self) {
        if self.shutdown.load(Ordering::SeqCst) {
            return;
        }
        self.paused.store(true, Ordering::SeqCst);
        self.state_notify.notify_waiters();

        let _gate = self.flush_gate.lock().await;
        let _ = self.flush_locked().await;
    }

    /// 恢复定时器刷盘。已经停止时直接返回，不启动新任务。checkpoint 尚未调用。
    #[allow(dead_code)]
    pub(crate) async fn resume_after_checkpoint(&self) {
        if self.shutdown.load(Ordering::SeqCst) {
            return;
        }
        self.paused.store(false, Ordering::SeqCst);
        self.state_notify.notify_waiters();
    }

    /// 关闭：刷盘所有缓冲 + 停止后台 task（MS70 T2 / ISS93）
    ///
    /// 返回 `Result<(), WalError>`：最终 flush 失败或已有粘性首错返回错误；
    /// join 失败也返回错误并记录为粘性失败。成功关闭后重复调用返回 `Ok(())`，
    /// 曾失败则重复调用返回同一粘性错误。
    pub async fn shutdown(&self) -> Result<(), WalError> {
        let flush_result = {
            let _gate = self.flush_gate.lock().await;
            self.shutdown.store(true, Ordering::SeqCst);
            self.flush_locked().await
        };

        self.state_notify.notify_waiters();
        self.flush_notify.notify_one();

        let handle = {
            let mut guard = self.flush_handle.lock().unwrap();
            guard.take()
        };

        let join_result = match handle {
            Some(handle) => handle.await.map_err(|e| {
                let error = WalError::IoError(format!("flush loop join failed: {e}"));
                self.record_fatal(&error);
                error
            }),
            None => Ok(()),
        };

        match (flush_result, join_result) {
            (Err(e), _) => Err(e),
            (Ok(()), Err(e)) => Err(e),
            (Ok(()), Ok(())) => Ok(()),
        }
    }

    /// 暂停且尚未停止时等待恢复或停止。等待期间不持有刷盘闸门。
    ///
    /// `state_notify` 使用 `notify_waiters`，`Notified` 在创建后就能收到这次唤醒。
    async fn wait_until_flush_allowed(&self) {
        loop {
            let notified = self.state_notify.notified();
            if self.shutdown.load(Ordering::SeqCst) || !self.paused.load(Ordering::SeqCst) {
                return;
            }
            notified.await;
        }
    }

    /// 容量触发的刷盘：暂停时先放开闸门等待，恢复或停止后再写。
    async fn flush_after_pause(&self) {
        loop {
            self.wait_until_flush_allowed().await;
            let _gate = self.flush_gate.lock().await;
            if !self.shutdown.load(Ordering::SeqCst) && self.paused.load(Ordering::SeqCst) {
                continue;
            }
            let _ = self.flush_locked().await;
            break;
        }
    }

    /// 调用方必须已经持有 `flush_gate`。
    ///
    /// 取走缓冲和 pending，尝试 `write_batch`，然后向本次取走的全部等待者
    /// 回写结果并唤醒。粘性失败后不再写盘：丢弃新记录并向等待者回写粘性首错。
    ///
    /// MS44 Iter002（T3）：本次刷盘的 Io（`write_batch` 的整段耗时）与
    /// Schedule（通知到开始处理这批的间隔）只回写给被这次刷盘释放、且带
    /// 诊断槽的等待者——先回写、后唤醒，保证语句侧读到的是本次的值。
    async fn flush_locked(&self) -> Result<(), WalError> {
        let records: Vec<(u64, WalRecord)>;
        let committed_tx_ids: Vec<u64>;
        // 本批开始处理的时刻（Schedule 的终点）。
        let batch_start = Instant::now();

        {
            records = {
                let mut rx = self.records_rx.lock().unwrap();
                let mut taken = Vec::new();
                while let Ok(item) = rx.try_recv() {
                    taken.push(item);
                }
                taken
            };
            committed_tx_ids = {
                let mut rx = self.pending_rx.lock().unwrap();
                let mut taken = Vec::new();
                while let Ok(tx_id) = rx.try_recv() {
                    taken.push(tx_id);
                }
                taken
            };
        }

        // 本批等待者（含诊断归属）：先取走，写盘后再回写并唤醒。
        let waiters: Vec<CommitWaiter> = {
            let mut waiters = self.commit_waiters.lock().unwrap();
            let mut taken = Vec::with_capacity(committed_tx_ids.len());
            for tx_id in &committed_tx_ids {
                if let Some(waiter) = waiters.remove(tx_id) {
                    taken.push(waiter);
                }
            }
            taken
        };

        // T1（ISS90）：粘性失败后不再写后续批——唤醒本批等待者并返回首错。
        if let Some(sticky) = self.fatal_error() {
            for waiter in &waiters {
                *waiter.result.lock().unwrap() = Some(Err(sticky.clone()));
            }
            for waiter in waiters {
                waiter.notify.notify_one();
            }
            return Err(sticky);
        }

        // 有诊断归属的等待者才需要给写盘计时（采集全关时零成本）。
        let tracing = waiters.iter().any(|waiter| waiter.slot.is_some());
        let mut io = Duration::ZERO;
        // T5（ms60）：本次刷盘的实际写入结果——所有等待者据此得 `Ok`/`Err`。
        // 空记录批（无写入发生）按 `Ok` 计。
        let mut write_result: Result<(), WalError> = Ok(());

        if !records.is_empty() {
            match self.wal_writer.get_current_lsn().await {
                Err(e) => {
                    let err = WalError::WriteOutcomeUnknown(format!(
                        "WAL position read failed before batch: {e}"
                    ));
                    self.record_fatal(&err);
                    write_result = Err(err);
                }
                Ok(base_offset) => {
                    let mut file_offset_lsn_records = Vec::with_capacity(records.len());
                    let mut offset = base_offset;
                    for (_logical_lsn, record) in records {
                        let on_disk_len = self
                            .wal_writer
                            .framed_len(record.serialize_with_lsn(offset).len() as u64);
                        file_offset_lsn_records.push((offset, record));
                        offset += on_disk_len;
                    }

                    // Io = 这次 `write_batch` 的整段耗时（失败也照记）。失败仍
                    // 回写并唤醒所有等待者（不悬挂）。
                    let io_start = if tracing { Some(Instant::now()) } else { None };
                    write_result = self
                        .wal_writer
                        .write_batch(file_offset_lsn_records)
                        .await;
                    io = io_start
                        .map(|start| start.elapsed())
                        .unwrap_or(Duration::ZERO);
                    if let Err(e) = &write_result {
                        self.record_fatal(e);
                    }
                }
            }
        }

        // 回写结果与 Io、Schedule（先回写，后唤醒）。
        for waiter in &waiters {
            *waiter.result.lock().unwrap() = Some(write_result.clone());
            let Some(slot) = &waiter.slot else {
                continue;
            };
            // 通知到达时刷盘循环不在空等（正忙）时，调度等待记 0。
            let schedule = if waiter.flush_was_idle {
                batch_start
                    .checked_duration_since(waiter.notified_at)
                    .unwrap_or(Duration::ZERO)
            } else {
                Duration::ZERO
            };
            slot.record_flush(waiter.stage_id, io, schedule);
        }

        for waiter in waiters {
            waiter.notify.notify_one();
        }

        write_result
    }
}

/// 已过提交点、等待刷盘确认的提交等待句柄。
///
/// 持有通知句柄、结果槽与诊断归属；`wait` 可在独立终局任务中运行，调用方
/// future 被丢弃只放弃等待，不丢弃该句柄（由终局任务拥有所有权）。
pub(crate) struct PreparedCommit {
    notify: Arc<Notify>,
    result: WaitResultSlot,
    slot: Option<WaitSlot>,
    stage_id: Option<u64>,
    /// Queue 等待起点：调用方提交点捕获（无等待槽时为 `None`）。
    queue_start: Option<Instant>,
    needs_shutdown_flush: bool,
}

impl PreparedCommit {
    pub(crate) async fn wait(self, buffer: &WALBuffer) -> Result<(), WalError> {
        if self.needs_shutdown_flush {
            buffer.do_flush().await;
        }
        // Queue：刷盘任务先回写、后唤醒；起点已在调用方提交点捕获。
        self.notify.notified().await;
        if let Some(start) = self.queue_start {
            let elapsed = start.elapsed();
            let (io, schedule) = self
                .slot
                .as_ref()
                .and_then(|slot| slot.last_flush(self.stage_id))
                .map(|flush| (flush.io, flush.schedule))
                .unwrap_or((Duration::ZERO, Duration::ZERO));
            let queue = elapsed.saturating_sub(io).saturating_sub(schedule);
            crate::diagnostics::record_wait(Category::Queue, queue);
        }
        self.result
            .lock()
            .unwrap()
            .take()
            .expect("checked waiter must receive the flush result before being woken")
    }
}

impl std::fmt::Debug for WALBuffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WALBuffer")
            .field("capacity", &self.capacity)
            .field("flush_interval_ms", &self.flush_interval_ms)
            .field("shutdown", &self.shutdown.load(Ordering::SeqCst))
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::super::reader::WalReader;
    use super::super::record::WalRecord;
    use super::super::writer::WalWriter;
    use super::WALBuffer;
    use std::sync::Arc;
    use std::time::Duration;
    use tempfile::NamedTempFile;

    fn open_buffer(capacity: usize, flush_interval_ms: u64) -> (NamedTempFile, Arc<WALBuffer>) {
        let file = NamedTempFile::new().unwrap();
        let writer = Arc::new(WalWriter::open(file.path()).unwrap());
        let buffer = Arc::new(WALBuffer::new(writer, capacity, flush_interval_ms));
        (file, buffer)
    }

    fn read_records(db_path: &std::path::Path) -> Vec<WalRecord> {
        let wal_path = db_path.with_extension("wal");
        let mut reader = WalReader::open(&wal_path).unwrap();
        reader.read_all().unwrap()
    }

    fn contains_begin(records: &[WalRecord], tx_id: u64) -> bool {
        records
            .iter()
            .any(|record| matches!(record, WalRecord::BeginTxn { tx_id: id } if *id == tx_id))
    }

    #[tokio::test]
    async fn quiesce_flushes_then_pauses_timer() {
        let (file, buffer) = open_buffer(100, 50);
        buffer.start_flush_loop();

        buffer.append(WalRecord::BeginTxn { tx_id: 1 }).await;
        buffer.quiesce_for_checkpoint().await;

        let after_quiesce = read_records(file.path());
        assert!(
            contains_begin(&after_quiesce, 1),
            "first record should be in the WAL after quiesce, got {after_quiesce:?}"
        );

        buffer.append(WalRecord::BeginTxn { tx_id: 2 }).await;
        tokio::time::sleep(Duration::from_secs(1)).await;

        let while_paused = read_records(file.path());
        assert!(
            !contains_begin(&while_paused, 2),
            "second record must stay out of the WAL while the timer is paused, got {while_paused:?}"
        );

        buffer.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn quiesce_does_not_take_session_gate() {
        let (_file, buffer) = open_buffer(100, 10_000);
        buffer.start_flush_loop();

        let held = buffer.session_gate().lock().await;
        let quiesced =
            tokio::time::timeout(Duration::from_secs(2), buffer.quiesce_for_checkpoint()).await;
        assert!(
            quiesced.is_ok(),
            "quiesce_for_checkpoint must return within 2 seconds while the caller holds session_gate"
        );
        drop(held);

        buffer.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn resume_lets_timer_flush() {
        let (file, buffer) = open_buffer(100, 50);
        buffer.start_flush_loop();
        buffer.quiesce_for_checkpoint().await;
        buffer.append(WalRecord::BeginTxn { tx_id: 11 }).await;
        buffer.resume_after_checkpoint().await;

        tokio::time::sleep(Duration::from_secs(1)).await;
        let records = read_records(file.path());
        assert!(
            contains_begin(&records, 11),
            "timer should write the buffered record within 1 second after resume, got {records:?}"
        );

        buffer.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn shutdown_after_quiesce_flushes_paused_records() {
        let (file, buffer) = open_buffer(100, 10_000);
        buffer.start_flush_loop();
        buffer.quiesce_for_checkpoint().await;
        buffer.append(WalRecord::BeginTxn { tx_id: 21 }).await;

        let stopped = tokio::time::timeout(Duration::from_secs(2), buffer.shutdown()).await;
        assert!(
            stopped.is_ok(),
            "shutdown after quiesce should finish within 2 seconds"
        );
        stopped
            .unwrap()
            .expect("shutdown after quiesce must report success");

        let records = read_records(file.path());
        assert!(
            contains_begin(&records, 21),
            "shutdown should flush the record appended while paused, got {records:?}"
        );
    }

    #[tokio::test]
    async fn resume_after_shutdown_does_not_flush_by_timer() {
        let (file, buffer) = open_buffer(100, 50);
        buffer.start_flush_loop();
        buffer.shutdown().await.unwrap();
        buffer.resume_after_checkpoint().await;
        buffer.append(WalRecord::BeginTxn { tx_id: 31 }).await;

        tokio::time::sleep(Duration::from_secs(1)).await;
        let records = read_records(file.path());
        assert!(
            !contains_begin(&records, 31),
            "resume after shutdown must not start a timer that writes the record, got {records:?}"
        );
    }

    #[tokio::test]
    async fn second_shutdown_returns() {
        let (_file, buffer) = open_buffer(100, 10_000);
        buffer.start_flush_loop();
        buffer
            .shutdown()
            .await
            .expect("first shutdown must report success");
        buffer
            .shutdown()
            .await
            .expect("repeated shutdown after success must return Ok");
    }

    #[tokio::test]
    async fn overlapping_do_flush_preserves_record_count() {
        let (file, buffer) = open_buffer(100, 10_000);
        let count = 4u64;
        for tx_id in 0..count {
            buffer.append(WalRecord::BeginTxn { tx_id }).await;
        }

        let first = buffer.clone();
        let second = buffer.clone();
        let left = tokio::spawn(async move {
            first.do_flush().await;
        });
        let right = tokio::spawn(async move {
            second.do_flush().await;
        });
        left.await.unwrap();
        right.await.unwrap();

        let records = read_records(file.path());
        assert_eq!(
            records.len(),
            count as usize,
            "concurrent do_flush should leave each record readable once, got {records:?}"
        );
    }

    #[tokio::test]
    async fn append_enqueues_on_the_record_channel() {
        let (file, buffer) = open_buffer(100, 10_000);

        buffer.append(WalRecord::BeginTxn { tx_id: 7 }).await;

        let queued = {
            let mut rx = buffer.records_rx.lock().unwrap();
            rx.try_recv()
                .expect("appended record should be waiting on records_rx")
        };
        assert!(
            matches!(&queued, (_lsn, WalRecord::BeginTxn { tx_id: 7 })),
            "records_rx should yield the appended BeginTxn before flush, got {queued:?}"
        );

        let records = read_records(file.path());
        assert!(
            !contains_begin(&records, 7),
            "record must stay out of the WAL until flush, got {records:?}"
        );

        buffer.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn commit_id_is_queued_on_the_channel() {
        let (_file, buffer) = open_buffer(100, 10_000);

        let waiting = buffer.clone();
        let handle = tokio::spawn(async move {
            waiting
                .append_and_wait_checked(
                    WalRecord::CommitTxn {
                        tx_id: 7,
                        timestamp: 0,
                    },
                    7,
                )
                .await
        });

        let queued = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let len = {
                    let rx = buffer.pending_rx.lock().unwrap();
                    rx.len()
                };
                if len == 1 {
                    return;
                }
                tokio::task::yield_now().await;
            }
        })
        .await;
        assert!(
            queued.is_ok(),
            "pending_rx should hold one transaction id within 2 seconds"
        );
        assert!(
            !handle.is_finished(),
            "append_commit_and_wait must still be waiting before do_flush"
        );

        buffer.do_flush().await;

        let joined = tokio::time::timeout(Duration::from_secs(2), handle)
            .await
            .expect("append_commit_and_wait should finish within 2 seconds after do_flush");
        assert_eq!(joined.expect("commit task should not panic"), Ok(()));
    }

    // change ms60-cross-file-commit Iteration 001 / Cycle 000（T5）：检查等待
    // 通道的两段 RED。

    /// armed `WalFsync` → `write_batch` 整批失败、零字节落盘：检查等待者
    /// 收到实际失败而不是 `Ok`；记录缺席；失败进入粘性 fail-stop，后续
    /// 等待/入队一律拒绝。
    #[tokio::test]
    async fn wal_fsync_failpoint_drops_whole_batch_out_of_wal() {
        let file = NamedTempFile::new().unwrap();
        let slot: crate::storage::IoFailPointSlot = Arc::new(std::sync::Mutex::new(None));
        let writer = Arc::new(
            WalWriter::open_with_io_failpoint(file.path(), Arc::clone(&slot), None).unwrap(),
        );
        let buffer = Arc::new(WALBuffer::new(writer, 100, 10_000));
        buffer.start_flush_loop();

        buffer.append(WalRecord::BeginTxn { tx_id: 1 }).await;
        *slot.lock().unwrap() = Some(crate::storage::IoFailPoint::WalFsync);
        let err = buffer
            .append_and_wait_checked(
                WalRecord::CommitTxn {
                    tx_id: 1,
                    timestamp: 0,
                },
                1,
            )
            .await
            .expect_err("checked wait must surface the whole-batch failure");
        assert!(
            err.to_string().contains("injected io failure (wal fsync)"),
            "failure must name the injected fsync fault, got {err}"
        );
        assert!(
            buffer.fatal_error().is_some(),
            "a failed flush must enter sticky fail-stop"
        );

        let records = read_records(file.path());
        assert!(
            !contains_begin(&records, 1),
            "armed WalFsync must fail the whole batch before any byte lands, got {records:?}"
        );

        // 粘性失败：后续等待立即拒绝且新记录不入队。
        let second = buffer
            .append_and_wait_checked(WalRecord::BeginTxn { tx_id: 2 }, 2)
            .await
            .expect_err("sticky failure must reject subsequent waits");
        assert!(
            second.to_string().contains("injected io failure (wal fsync)"),
            "subsequent wait must report the sticky error, got {second}"
        );
        assert!(
            !read_records(file.path())
                .iter()
                .any(|record| matches!(record, WalRecord::BeginTxn { tx_id: 2 })),
            "records appended after fail-stop must not reach the WAL"
        );

        assert!(
            buffer.shutdown().await.is_err(),
            "sticky failure must persist through shutdown"
        );
    }

    /// （RED-b）armed `WalFsync` → 检查等待者得 `Err`；未 arm → `Ok` 且记录
    /// 在盘（成功路径字节不变见证）。
    /// pre-fix：stub 恒 `Ok`（RED）。
    #[tokio::test]
    async fn checked_wait_surfaces_write_batch_failure() {
        let file = NamedTempFile::new().unwrap();
        let slot: crate::storage::IoFailPointSlot = Arc::new(std::sync::Mutex::new(None));
        let writer = Arc::new(
            WalWriter::open_with_io_failpoint(file.path(), Arc::clone(&slot), None).unwrap(),
        );
        let buffer = Arc::new(WALBuffer::new(writer, 100, 10_000));
        buffer.start_flush_loop();

        // 未 arm：检查等待 `Ok`，记录在盘。
        buffer
            .append_and_wait_checked(WalRecord::BeginTxn { tx_id: 1 }, 1)
            .await
            .expect("checked wait must succeed without an armed failpoint");
        assert!(
            contains_begin(&read_records(file.path()), 1),
            "success-path record must land in the WAL"
        );

        // armed：检查等待者按本次 write_batch 实际结果得 `Err`。
        *slot.lock().unwrap() = Some(crate::storage::IoFailPoint::WalFsync);
        buffer
            .append_and_wait_checked(WalRecord::BeginTxn { tx_id: 2 }, 2)
            .await
            .expect_err("checked wait must surface the whole-batch failure");

        assert!(
            !contains_begin(&read_records(file.path()), 2),
            "failed batch must leave the record out of the WAL"
        );

        assert!(
            buffer.shutdown().await.is_err(),
            "sticky failure must persist through shutdown"
        );
    }

    /// 混合批失败对所有等待者一致：同一次失败刷盘内的两个检查等待者都
    /// 收到 `Err`，整批记录缺席。
    #[tokio::test]
    async fn mixed_batch_failure_surfaces_to_all_waiters() {
        let file = NamedTempFile::new().unwrap();
        let slot: crate::storage::IoFailPointSlot = Arc::new(std::sync::Mutex::new(None));
        let writer = Arc::new(
            WalWriter::open_with_io_failpoint(file.path(), Arc::clone(&slot), None).unwrap(),
        );
        let buffer = Arc::new(WALBuffer::new(writer, 100, 10_000));

        let first = buffer.clone();
        let first_handle = tokio::spawn(async move {
            first
                .append_and_wait_checked(WalRecord::BeginTxn { tx_id: 1 }, 1)
                .await
        });
        let second = buffer.clone();
        let second_handle = tokio::spawn(async move {
            second
                .append_and_wait_checked(WalRecord::BeginTxn { tx_id: 2 }, 2)
                .await
        });

        // 两个等待者都登记完成（pending 发送在登记之后、同一闸内——len 达 2
        // 即两个等待者均已在册；`commit_id_is_queued_on_the_channel` 先例）。
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let len = {
                    let rx = buffer.pending_rx.lock().unwrap();
                    rx.len()
                };
                if len == 2 {
                    return;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("both waiters must register within 2 seconds");

        *slot.lock().unwrap() = Some(crate::storage::IoFailPoint::WalFsync);
        buffer.do_flush().await;

        let first_result = tokio::time::timeout(Duration::from_secs(2), first_handle)
            .await
            .expect("first waiter must be woken by the flush")
            .expect("first waiter task must not panic");
        let second_result = tokio::time::timeout(Duration::from_secs(2), second_handle)
            .await
            .expect("second waiter must be woken by the flush")
            .expect("second waiter task must not panic");
        assert!(
            first_result.is_err(),
            "first checked waiter must surface the whole-batch failure"
        );
        assert!(
            second_result.is_err(),
            "second checked waiter must surface the whole-batch failure"
        );

        let records = read_records(file.path());
        assert!(
            !contains_begin(&records, 1) && !contains_begin(&records, 2),
            "the failed batch must leave both records out of the WAL, got {records:?}"
        );

        assert!(
            buffer.shutdown().await.is_err(),
            "sticky failure must persist through shutdown"
        );
    }

    /// 成功路径：检查等待 `Ok` 且记录持久在盘。
    #[tokio::test]
    async fn checked_wait_success_returns_ok_and_record_persists() {
        let file = NamedTempFile::new().unwrap();
        let slot: crate::storage::IoFailPointSlot = Arc::new(std::sync::Mutex::new(None));
        let writer = Arc::new(
            WalWriter::open_with_io_failpoint(file.path(), Arc::clone(&slot), None).unwrap(),
        );
        let buffer = Arc::new(WALBuffer::new(writer, 100, 10_000));
        buffer.start_flush_loop();

        buffer
            .append_and_wait_checked(WalRecord::BeginTxn { tx_id: 11 }, 11)
            .await
            .expect("checked wait must succeed without an armed failpoint");
        assert!(
            contains_begin(&read_records(file.path()), 11),
            "success-path record must land in the WAL"
        );

        buffer.shutdown().await.unwrap();
    }

    /// 粘性失败：失败刷盘后后续检查等待立即返回粘性首错、`append` 不再
    /// 入队、`do_flush` 也不写出新批。
    #[tokio::test]
    async fn sticky_failure_blocks_subsequent_waits_and_flushes() {
        let file = NamedTempFile::new().unwrap();
        let slot: crate::storage::IoFailPointSlot = Arc::new(std::sync::Mutex::new(None));
        let writer = Arc::new(
            WalWriter::open_with_io_failpoint(file.path(), Arc::clone(&slot), None).unwrap(),
        );
        let buffer = Arc::new(WALBuffer::new(writer, 100, 10_000));
        buffer.start_flush_loop();

        *slot.lock().unwrap() = Some(crate::storage::IoFailPoint::WalFsync);
        buffer
            .append_and_wait_checked(WalRecord::BeginTxn { tx_id: 1 }, 1)
            .await
            .expect_err("armed fsync failure must surface");
        let sticky = buffer.fatal_error().expect("sticky fatal error must be recorded");

        let again = buffer
            .append_and_wait_checked(WalRecord::BeginTxn { tx_id: 2 }, 2)
            .await
            .expect_err("sticky failure must reject later waits");
        assert_eq!(again, sticky, "later waits must observe the sticky first error");

        buffer.append(WalRecord::BeginTxn { tx_id: 3 }).await;
        buffer.do_flush().await;

        let records = read_records(file.path());
        assert!(
            !contains_begin(&records, 1)
                && !contains_begin(&records, 2)
                && !contains_begin(&records, 3),
            "fail-stop must not write any record after the failed batch, got {records:?}"
        );

        assert!(
            buffer.shutdown().await.is_err(),
            "sticky failure must persist through shutdown"
        );
    }

    /// 暂停定时器、入未刷记录、arm `WalFsync`：`shutdown` 返回 Err 且记录未
    /// 落盘；再次 `shutdown` 仍返回同一粘性错误（不洗白）。
    #[tokio::test]
    async fn shutdown_surfaces_flush_failure_and_is_sticky() {
        let file = NamedTempFile::new().unwrap();
        let slot: crate::storage::IoFailPointSlot = Arc::new(std::sync::Mutex::new(None));
        let writer = Arc::new(
            WalWriter::open_with_io_failpoint(file.path(), Arc::clone(&slot), None).unwrap(),
        );
        let buffer = Arc::new(WALBuffer::new(writer, 100, 10_000));
        buffer.start_flush_loop();
        buffer.quiesce_for_checkpoint().await;
        buffer.append(WalRecord::BeginTxn { tx_id: 41 }).await;
        *slot.lock().unwrap() = Some(crate::storage::IoFailPoint::WalFsync);

        let err = buffer
            .shutdown()
            .await
            .expect_err("shutdown must surface the flush failure");
        assert!(
            err.to_string().contains("injected io failure (wal fsync)"),
            "shutdown error must name the injected fsync: {err}"
        );
        assert!(
            !contains_begin(&read_records(file.path()), 41),
            "failed shutdown flush must leave the record absent from the WAL"
        );
        let again = buffer
            .shutdown()
            .await
            .expect_err("repeated shutdown must keep returning the failure");
        assert!(
            again.to_string().contains("injected io failure (wal fsync)"),
            "repeated shutdown must not whitewash the failure: {again}"
        );
    }
}
