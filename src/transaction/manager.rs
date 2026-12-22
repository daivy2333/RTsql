use crate::storage::page_format::SlottedPageRef;
use crate::storage::{
    corrupted_data_page_slot_count_error, corrupted_data_page_slot_error,
    read_tuple_from_data_page, update_version_header_in_data_page, BufferPool, PageId, Result,
    RowId, StorageError, TableMeta,
};
use crate::transaction::{Snapshot, TransactionError, TransactionId, VersionHeader};
use crate::wal::{WALBuffer, WalError, WalRecord};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::RwLock;

/// 墓碑行索引还原时的版本链回溯上限（MS24 Iter001 replan 2.9/D9）——仅防御
/// 损坏库的无环性；正常链长受版本链深度限制，远小于该值。
const MAX_TOMBSTONE_CHAIN_WALK: usize = 64;

/// Transaction state
#[derive(Debug, Clone, PartialEq)]
pub enum TransactionState {
    Active,
    Committed,
    Aborted,
}

/// Transaction represents an active database transaction
pub struct Transaction {
    id: u64,
    snapshot: Snapshot,
    state: TransactionState,
}

impl Transaction {
    pub fn new(id: u64, snapshot: Snapshot) -> Self {
        Self {
            id,
            snapshot,
            state: TransactionState::Active,
        }
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn snapshot(&self) -> &Snapshot {
        &self.snapshot
    }

    pub fn state(&self) -> TransactionState {
        self.state.clone()
    }
}

/// 每事务账面（MS68 Iteration 000，design D1/D8）：begin 快照与 begin 时的
/// 写者 epoch。Serializable 显式事务据此让每条语句读同一份快照，并在首写
/// 校验 `begin_write_epoch == TxRegistry::write_epoch`。
struct SerialContext {
    snapshot: Snapshot,
    begin_write_epoch: u64,
}

/// 事务账面关键区（MS68 Iteration 000，design D8）：活跃集合与写者 epoch
/// 同锁，`begin` 一次读到两者；每事务账面随活跃集合同锁登记与清理。
///
/// `write_epoch` 是「已提交的写事务计数」——仅当事务记录过版本且成功移出
/// 活跃集时 +1；所有隔离级别共用同一计数，Serializable 首写校验消费它。
#[derive(Default)]
struct TxRegistry {
    active: HashSet<u64>,
    write_epoch: u64,
    contexts: HashMap<u64, SerialContext>,
    /// MS68 T2：被串行化冲突中止（毒化）的事务——首写校验失败时登记，事务
    /// 终结时清理；毒化事务的后续语句与 COMMIT 均返回 40001。
    poisoned: HashSet<u64>,
    /// MS70 T1（ISS90）：提交写盘结果未知的事务——不可判定/fail-stop，
    /// 回收与回滚拒绝处理。
    indeterminate: HashSet<u64>,
    /// MS70 T1（ISS90）：CommitTxn 已持久但本地最终化失败——fail-stop，
    /// 阻止 checkpoint 截断 WAL。
    committed_pending: HashSet<u64>,
}

/// TransactionManager manages transaction lifecycle
///
/// - begin: allocate TxId, create snapshot, record in active list
/// - commit: remove from active list, mark committed
/// - abort: remove from active list, mark aborted
pub struct TransactionManager {
    tx_id_allocator: TransactionId,
    registry: RwLock<TxRegistry>,
    // M10: 跟踪每个事务的未提交版本，按表聚合以支持多表事务回滚（MS07-T04）
    tx_versions: RwLock<HashMap<u64, HashMap<String, HashSet<RowId>>>>,
    // WAL buffer for writing transaction lifecycle records
    wal_buffer: RwLock<Option<Arc<WALBuffer>>>,
}

impl TransactionManager {
    pub fn new() -> Self {
        Self {
            tx_id_allocator: TransactionId::new(),
            registry: RwLock::new(TxRegistry::default()),
            tx_versions: RwLock::new(HashMap::new()),
            wal_buffer: RwLock::new(None),
        }
    }

    pub async fn set_wal_buffer(&self, wal_buffer: Arc<WALBuffer>) {
        *self.wal_buffer.write().await = Some(wal_buffer);
    }

    /// Begin a new transaction
    ///
    /// - Allocates unique TxId
    /// - Records active transactions and the writer epoch atomically, then
    ///   creates the snapshot and the per-transaction ledger entry
    pub async fn begin(&self) -> Transaction {
        let tx_id = self.tx_id_allocator.allocate();

        // WAL: write BeginTxn record
        if let Some(wal) = self.wal_buffer.read().await.as_ref() {
            wal.append(WalRecord::BeginTxn { tx_id }).await;
        }

        // MS68（D8）：活跃集、写者 epoch、自身登记与每事务账面在同一写锁内
        // 完成——快照与 begin epoch 必然一致。
        let snapshot = {
            let mut registry = self.registry.write().await;
            let active_ids: Vec<u64> = registry.active.iter().copied().collect();
            let begin_write_epoch = registry.write_epoch;
            let snapshot = Snapshot::new(tx_id, active_ids);
            registry.active.insert(tx_id);
            registry.contexts.insert(
                tx_id,
                SerialContext {
                    snapshot: snapshot.clone(),
                    begin_write_epoch,
                },
            );
            snapshot
        };
        Transaction::new(tx_id, snapshot)
    }

    /// Commit a transaction
    ///
    /// - Marks all versions as committed
    /// - Removes from active list
    /// - Clears tx_versions
    ///
    /// Compatibility wrapper for callers without table metadata (manager-only
    /// unit tests); database paths resolve table metadata and call
    /// [`Self::commit_with_tables`] so a known WAL write failure can run the
    /// local abort cleanup.
    pub async fn commit(&self, tx: Transaction, buffer_pool: &BufferPool) -> Result<()> {
        self.commit_with_tables(tx, buffer_pool, &HashMap::new())
            .await
    }

    /// Commit with resolved table metadata for local failure cleanup (MS70 T1 / ISS90).
    ///
    /// Success is reported only after the checked WAL wait confirms `CommitTxn`
    /// durability, versions are marked committed, the active entry is removed and
    /// `tx_versions` is cleared. A known WAL write failure performs local abort
    /// cleanup without writing another WAL record; an unknown write outcome marks
    /// the transaction indeterminate (no abort/no cleanup); a local finalization
    /// failure after durable persistence marks it committed-pending.
    pub(crate) async fn commit_with_tables(
        &self,
        tx: Transaction,
        buffer_pool: &BufferPool,
        tables: &HashMap<String, Arc<TableMeta>>,
    ) -> Result<()> {
        let tx_id = tx.id();

        // WAL: write CommitTxn and wait for persistence (Group Commit).
        // The session gate covers only this wait; checkpoint and close cannot
        // run their quiesce/nine-step sequence in the middle of it.
        let wal = self.wal_buffer.read().await.clone();
        if let Some(wal) = wal {
            if let Some(sticky) = wal.fatal_error() {
                return Err(self
                    .handle_commit_wal_failure(tx_id, sticky, buffer_pool, tables)
                    .await);
            }
            // MS44 Iter002（T3）：会话闸门的等待记为 Lock——只含这一次
            // `.lock().await`，不含之后的刷盘等待（Queue）。
            let gate_start = crate::diagnostics::wait_timing_start();
            let session_guard = wal.session_gate().lock().await;
            if let Some(start) = gate_start {
                crate::diagnostics::record_wait(
                    crate::diagnostics::Category::Lock,
                    start.elapsed(),
                );
            }
            let timestamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64;
            let record = WalRecord::CommitTxn { tx_id, timestamp };
            let wait_result = wal.append_and_wait_checked(record, tx_id).await;
            drop(session_guard);
            if let Err(e) = wait_result {
                return Err(self
                    .handle_commit_wal_failure(tx_id, e, buffer_pool, tables)
                    .await);
            }
        }

        // M10: Mark all versions as committed. CommitTxn is durable here:
        // a failure leaves the active entry and versions for recovery
        // backfill and blocks checkpoint truncation via committed_pending.
        if let Err(e) = self.commit_mark_versions(tx_id, buffer_pool).await {
            let detail = e.to_string();
            self.mark_committed_pending(tx_id).await;
            return Err(StorageError::CommittedLocalFinalizationFailed { tx_id, detail });
        }
        let recorded_versions = self.tx_has_versions(tx_id).await;

        // Remove from active list (and drop the per-transaction ledger entry);
        // a versioned commit advances the writer epoch in the same critical
        // section so waiters observe the new epoch with the removal. A missing
        // active entry means the id was already terminal (for example a
        // repeated commit of an already-committed transaction): report the
        // finalization error without recording a recoverable pending state.
        {
            let mut registry = self.registry.write().await;
            if !registry.active.remove(&tx_id) {
                drop(registry);
                let detail = TransactionError::AlreadyCommitted(tx_id).to_string();
                return Err(StorageError::CommittedLocalFinalizationFailed { tx_id, detail });
            }
            if recorded_versions {
                registry.write_epoch += 1;
            }
            registry.contexts.remove(&tx_id);
            registry.poisoned.remove(&tx_id);
            registry.committed_pending.remove(&tx_id);
        }

        // Clear tx_versions
        self.tx_versions.write().await.remove(&tx_id);

        Ok(())
    }

    async fn handle_commit_wal_failure(
        &self,
        tx_id: u64,
        error: WalError,
        buffer_pool: &BufferPool,
        tables: &HashMap<String, Arc<TableMeta>>,
    ) -> StorageError {
        if matches!(error, WalError::WriteOutcomeUnknown(_)) {
            self.mark_indeterminate(tx_id).await;
            return StorageError::CommitOutcomeUnknown {
                tx_id,
                detail: error.to_string(),
            };
        }
        // Known failure: CommitTxn is not durable. Clean up locally without
        // relying on another WAL write; on cleanup failure keep the active
        // entry so a retry observes the same state.
        match self.abort_local_cleanup(tx_id, buffer_pool, tables).await {
            Ok(()) => error.into(),
            Err(cleanup_err) => StorageError::ExecutionError(format!(
                "commit failed: {error}; local abort cleanup failed: {cleanup_err}"
            )),
        }
    }

    /// MS70 T1：known commit failure 的本地中止清理——不写 WAL 记录，按
    /// 既有中止路径还原索引/墓碑化版本并移出活跃集/清账目。
    pub(crate) async fn abort_local_cleanup(
        &self,
        tx_id: u64,
        buffer_pool: &BufferPool,
        tables: &HashMap<String, Arc<TableMeta>>,
    ) -> Result<()> {
        self.abort_cleanup_versions(tx_id, buffer_pool, tables)
            .await?;
        {
            let mut registry = self.registry.write().await;
            if !registry.active.remove(&tx_id) {
                return Err(TransactionError::AlreadyAborted(tx_id).into());
            }
            registry.contexts.remove(&tx_id);
            registry.poisoned.remove(&tx_id);
        }
        self.tx_versions.write().await.remove(&tx_id);
        Ok(())
    }

    pub(crate) async fn mark_indeterminate(&self, tx_id: u64) {
        self.registry.write().await.indeterminate.insert(tx_id);
    }

    pub(crate) async fn is_indeterminate(&self, tx_id: u64) -> bool {
        self.registry.read().await.indeterminate.contains(&tx_id)
    }

    pub(crate) async fn mark_committed_pending(&self, tx_id: u64) {
        self.registry
            .write()
            .await
            .committed_pending
            .insert(tx_id);
    }

    pub(crate) async fn is_committed_pending(&self, tx_id: u64) -> bool {
        self.registry.read().await.committed_pending.contains(&tx_id)
    }

    /// MS70 T1：是否存在不可判定或已持久但本地最终化未完成的事务。
    pub async fn has_unresolved_commit_states(&self) -> bool {
        let registry = self.registry.read().await;
        !registry.indeterminate.is_empty() || !registry.committed_pending.is_empty()
    }

    /// Abort a transaction
    ///
    /// - Cleans up uncommitted versions (M10), rolling back each table's
    ///   index entries via the resolved `TableMeta` map (MS07-T04)
    /// - Removes from active list
    /// - Clears tx_versions
    pub async fn abort(
        &self,
        tx: Transaction,
        buffer_pool: &BufferPool,
        tables: &HashMap<String, Arc<TableMeta>>,
    ) -> Result<()> {
        let tx_id = tx.id();
        self.abort_by_id(tx_id, buffer_pool, tables).await
    }

    /// Abort a transaction addressed by id (MS34 Iter000, T01).
    ///
    /// Same path as [`TransactionManager::abort`] — WAL `AbortTxn` record,
    /// uncommitted version cleanup (index entries restored, versions
    /// tombstoned), removal from the active list, `tx_versions` cleared —
    /// but the transaction is addressed by id instead of by an owned handle.
    /// The abandoned-implicit-transaction reclaim holds only the id (the
    /// statement future that owned the handle is gone).
    pub async fn abort_by_id(
        &self,
        tx_id: u64,
        buffer_pool: &BufferPool,
        tables: &HashMap<String, Arc<TableMeta>>,
    ) -> Result<()> {
        // MS70 T1：提交结果未知的事务不可判定——拒绝中止/回滚，由恢复判定。
        if self.is_indeterminate(tx_id).await {
            return Err(StorageError::CommitOutcomeUnknown {
                tx_id,
                detail: "refusing to abort a transaction with unknown commit outcome".to_string(),
            });
        }
        // MS70 T1：CommitTxn 已持久（本地最终化未完成）的事务是已提交终局——
        // 拒绝中止/回滚，由恢复回填与 checkpoint 门控处理。
        if self.is_committed_pending(tx_id).await {
            return Err(StorageError::CommittedLocalFinalizationFailed {
                tx_id,
                detail: "refusing to abort a transaction whose commit is durable".to_string(),
            });
        }
        // WAL: write AbortTxn record (no need to wait for persistence)
        if let Some(wal) = self.wal_buffer.read().await.as_ref() {
            wal.append(WalRecord::AbortTxn { tx_id }).await;
        }

        // M10: Cleanup uncommitted versions
        self.abort_cleanup_versions(tx_id, buffer_pool, tables)
            .await?;

        // Remove from active list (and drop the per-transaction ledger entry;
        // an abort never advances the writer epoch)
        {
            let mut registry = self.registry.write().await;
            if !registry.active.remove(&tx_id) {
                return Err(TransactionError::AlreadyAborted(tx_id).into());
            }
            registry.contexts.remove(&tx_id);
            registry.poisoned.remove(&tx_id);
        }

        // Clear tx_versions
        self.tx_versions.write().await.remove(&tx_id);

        Ok(())
    }

    /// Drop the version entries a transaction holds on the named tables
    /// (MS34 Iter000, T01).
    ///
    /// Used by the abandoned-implicit-transaction reclaim: a table that no
    /// longer exists (dropped after the statement was abandoned) has no data
    /// and no index entry left to restore — the drop already released them —
    /// so its version entries are removed from the manager before the abort
    /// runs. Otherwise the abort stops at the missing table meta and the
    /// transaction stays active.
    pub async fn discard_tx_version_tables(&self, tx_id: u64, table_names: &[String]) {
        let mut versions = self.tx_versions.write().await;
        let mut drop_tx = false;
        if let Some(entry) = versions.get_mut(&tx_id) {
            for name in table_names {
                entry.remove(name);
            }
            drop_tx = entry.is_empty();
        }
        if drop_tx {
            versions.remove(&tx_id);
        }
    }

    /// Get current active transactions
    pub async fn active_transactions(&self) -> Vec<u64> {
        self.registry
            .read()
            .await
            .active
            .iter()
            .copied()
            .collect()
    }

    /// MS68 T1：Serializable 显式事务的 begin 快照（克隆）——每条语句读同一
    /// 份快照；事务终结后返回 `None`。
    pub async fn tx_snapshot(&self, tx_id: u64) -> Option<Snapshot> {
        self.registry
            .read()
            .await
            .contexts
            .get(&tx_id)
            .map(|context| context.snapshot.clone())
    }

    /// MS68 T1：当前写者 epoch（已提交的写事务计数）——Serializable 首写
    /// 校验的判据（T2 消费），也供账面单测观察递增点。
    pub async fn write_epoch(&self) -> u64 {
        self.registry.read().await.write_epoch
    }

    /// MS68 T2（design D2/D3）：Serializable 首写校验——事务的 begin write
    /// epoch 必须等于当前写者 epoch（begin 之后没有任何写者提交）。账面缺失
    /// 时返回 `false`：没有 begin epoch 就无法证明可串行化。
    pub async fn first_write_permitted(&self, tx_id: u64) -> bool {
        let registry = self.registry.read().await;
        registry
            .contexts
            .get(&tx_id)
            .is_some_and(|context| context.begin_write_epoch == registry.write_epoch)
    }

    /// MS68 T2（design D3/R4）：首写冲突——毒化事务，后续语句与 COMMIT 都
    /// 返回 40001，ROLLBACK 成功收尾。
    pub async fn poison(&self, tx_id: u64) {
        self.registry.write().await.poisoned.insert(tx_id);
    }

    /// MS68 T2：事务是否已被串行化冲突毒化。
    pub async fn is_poisoned(&self, tx_id: u64) -> bool {
        self.registry.read().await.poisoned.contains(&tx_id)
    }

    /// 该事务是否记录过版本条目（`record_version` 的消费面）。提交时据此
    /// 决定是否递增写者 epoch；空条目表示只读事务。
    async fn tx_has_versions(&self, tx_id: u64) -> bool {
        self.tx_versions
            .read()
            .await
            .get(&tx_id)
            .is_some_and(|tables| tables.values().any(|rows| !rows.is_empty()))
    }

    /// Record a version created by this transaction (M10)
    ///
    /// Called by InsertExecutor/UpdateExecutor/DeleteExecutor when creating
    /// new versions. Versions are aggregated per table so an abort can roll
    /// back every table the transaction touched (MS07-T04).
    pub async fn record_version(&self, tx_id: u64, table_name: &str, row_id: RowId) {
        let mut versions = self.tx_versions.write().await;
        versions
            .entry(tx_id)
            .or_default()
            .entry(table_name.to_string())
            .or_default()
            .insert(row_id);
    }

    /// Get all versions recorded for a transaction, across all its tables
    /// (for testing)
    pub async fn get_tx_versions(&self, tx_id: u64) -> HashSet<RowId> {
        self.tx_versions
            .read()
            .await
            .get(&tx_id)
            .map(|tables| tables.values().flatten().copied().collect())
            .unwrap_or_default()
    }

    /// Get the per-table versions recorded for a transaction (for rollback)
    pub async fn tx_version_tables(&self, tx_id: u64) -> HashMap<String, HashSet<RowId>> {
        self.tx_versions
            .read()
            .await
            .get(&tx_id)
            .cloned()
            .unwrap_or_default()
    }

    /// Get tx_versions flattened across tables (for testing)
    pub async fn tx_versions(&self) -> HashMap<u64, HashSet<RowId>> {
        self.tx_versions
            .read()
            .await
            .iter()
            .map(|(tx_id, tables)| {
                (
                    *tx_id,
                    tables.values().flatten().copied().collect::<HashSet<_>>(),
                )
            })
            .collect()
    }

    /// Get current max TxId (for testing)
    pub fn current_tx_id(&self) -> u64 {
        self.tx_id_allocator.current()
    }

    /// Advance the tx id allocator past every id observed by recovery
    /// (MS09 Iter000 001-replan, D10): the next allocated id is strictly
    /// greater than `max_used`, so ids are never reused after a restart and
    /// the Read Committed high-water argument ("every id ≤ the allocator's
    /// current value is committed, aborted, or active") stays sound.
    pub fn advance_past(&self, max_used: u64) {
        self.tx_id_allocator.advance_past(max_used);
    }

    /// Commit by ID (MS60 T9 group-member commit path / MS69 T3): remove from
    /// the active set, advance the writer epoch when versions were recorded,
    /// drop the per-transaction ledger entry, and clear `tx_versions` after
    /// releasing the registry lock (same order rule as `commit`/`abort_by_id`).
    /// A missing id keeps the existing `NotFound` error without touching any
    /// ledger.
    pub async fn commit_by_id(&self, tx_id: u64) -> Result<()> {
        let recorded_versions = self.tx_has_versions(tx_id).await;
        {
            let mut registry = self.registry.write().await;

            if !registry.active.remove(&tx_id) {
                return Err(TransactionError::NotFound(tx_id).into());
            }
            if recorded_versions {
                registry.write_epoch += 1;
            }
            registry.contexts.remove(&tx_id);
            registry.poisoned.remove(&tx_id);
        }

        // Clear tx_versions (same order rule as commit/abort_by_id).
        self.tx_versions.write().await.remove(&tx_id);

        Ok(())
    }

    /// Mark all versions as committed (M10)
    pub async fn commit_mark_versions(&self, tx_id: u64, buffer_pool: &BufferPool) -> Result<()> {
        let versions = self.tx_versions.read().await;
        let tx_versions: HashSet<RowId> = versions
            .get(&tx_id)
            .map(|tables| tables.values().flatten().copied().collect())
            .unwrap_or_default();

        for row_id in tx_versions {
            buffer_pool.write_commit_tx_id(row_id, tx_id).await?;
            // M21: Clear page visibility summary after COMMIT mark
            let page_id = PageId(row_id.page_id as u64);
            buffer_pool.clear_all_visible(page_id);
        }

        Ok(())
    }

    /// Cleanup uncommitted versions on abort (M10 / ISS109)
    ///
    /// 按表聚合后对每张表调用 [`cleanup_table_versions`]：先从版本链解析每个
    /// 事务版本的存活还原目标（跳过本事务版本与已中和版本，目标去重），再逐
    /// 索引类型精确清理指向事务版本的条目（PK / 唯一 / 二级全覆盖），随后按
    /// 目标 tuple 幂等还原恰好一条存活条目，最后统一中和事务版本。终态与集合
    /// 迭代顺序无关。
    pub async fn abort_cleanup_versions(
        &self,
        tx_id: u64,
        buffer_pool: &BufferPool,
        tables: &HashMap<String, Arc<TableMeta>>,
    ) -> Result<()> {
        let versions = self.tx_versions.read().await;
        let tx_versions = versions.get(&tx_id).cloned().unwrap_or_default();
        drop(versions);

        for (table_name, row_ids) in tx_versions {
            let table_meta = tables.get(&table_name).ok_or_else(|| {
                StorageError::ExecutionError(format!(
                    "abort cleanup for tx {}: no table meta resolved for table '{}'",
                    tx_id, table_name
                ))
            })?;

            // change 2026-10-24-open-defect-batch-storage-ddl-legacy-evidence
            // Iteration 001（ISS24）：登记到 `tx_versions` 的版本之外，还要
            // 收回本事务在数据链上创建、但**未被登记**的版本——放弃窗口可能
            // 落在「写出版本槽」与「登记版本」之间，墓碑已在链上（按其删除者
            // 的事务状态压制前驱版本），而事务管理器看不到它 ⇒ 中止清理无法
            // 中和它 ⇒ 被放弃的改写隐藏了它已开始改写的行。
            let mut row_ids = row_ids;
            row_ids.extend(versions_created_by(buffer_pool, table_meta, tx_id).await?);
            let mut ordered_versions: Vec<RowId> = row_ids.into_iter().collect();
            ordered_versions.sort_by_key(|row_id| (row_id.page_id, row_id.slot_id));
            ordered_versions.dedup();
            cleanup_table_versions(buffer_pool, table_meta, tx_id, &ordered_versions).await?;
        }

        Ok(())
    }
}

/// 版本链目标解析：跳过本事务创建的版本与已中和（`create_tx_id == 0` 且
/// `is_deleted()`）的 aborted 版本，取首个非本事务存活版本；其它事务的
/// 墓碑不越过。无目标时返回 `None`。
async fn resolve_restore_target(
    buffer_pool: &BufferPool,
    tx_id: u64,
    start: Option<RowId>,
) -> Result<Option<RowId>> {
    let mut cursor = start;
    let mut steps = 0usize;
    while let Some(row_id) = cursor {
        if steps >= MAX_TOMBSTONE_CHAIN_WALK {
            break;
        }
        steps += 1;
        let header = match buffer_pool.read_version_header(row_id).await {
            Ok(header) => header,
            Err(_) => break,
        };
        if header.create_tx_id() == tx_id {
            cursor = header.next_version();
            continue;
        }
        if header.is_deleted() {
            if header.create_tx_id() == 0 {
                cursor = header.next_version();
                continue;
            }
            break;
        }
        return Ok(Some(row_id));
    }
    Ok(None)
}

type DerivedIndexKeys = (
    Option<Vec<u8>>,
    Vec<Option<Vec<u8>>>,
    Vec<Option<Vec<u8>>>,
);

/// 按表 schema 与键派生单一来源（`extract_index_keys`）从 tuple 派生 PK、
/// 唯一与二级键；tuple 不可按 schema 反序列化时返回 `None`（调用方走既有
/// 反查键回退）。
fn derive_index_keys_from_tuple(
    table_meta: &Arc<TableMeta>,
    unique_cols: &[Vec<usize>],
    tuple: &[u8],
) -> Option<DerivedIndexKeys> {
    let schema: Vec<crate::storage::page_format::ColumnType> = table_meta
        .columns
        .iter()
        .map(|(_, ct)| ct.clone())
        .collect();
    if crate::storage::page_format::deserialize_tuple_width(tuple, &schema).is_err() {
        return None;
    }
    Some(crate::wal::recovery::extract_index_keys(
        table_meta,
        unique_cols,
        tuple,
    ))
}

/// 清理阶段从单个事务版本自身 tuple 派生候选键（用于定位指向该版本的
/// 唯一/二级条目）；空 tuple（DELETE 墓碑）或不可解码时不提供候选。
async fn read_version_index_keys(
    buffer_pool: &BufferPool,
    table_meta: &Arc<TableMeta>,
    unique_cols: &[Vec<usize>],
    row_id: RowId,
) -> Result<Option<DerivedIndexKeys>> {
    let tuple = match read_tuple_from_data_page(buffer_pool, row_id, |_, bytes| {
        Ok(bytes.to_vec())
    })
    .await
    {
        Ok(tuple) => tuple,
        Err(StorageError::SlotNotFound(_)) => return Ok(None),
        Err(e) => return Err(e),
    };
    if tuple.is_empty() {
        return Ok(None);
    }
    Ok(derive_index_keys_from_tuple(table_meta, unique_cols, &tuple))
}

fn push_index_key_candidate(keys: &mut Vec<Vec<u8>>, key: &[u8]) {
    if !keys.iter().any(|existing| existing.as_slice() == key) {
        keys.push(key.to_vec());
    }
}

/// 目标 tuple 不可解码时的还原回退：记录清理时实际删除的条目键，按原键
/// 幂等回插到目标版本（与既有 `mvcc_abort_test` raw 夹具语义一致）。
struct FallbackRestoreKeys {
    pk: Vec<Vec<u8>>,
    unique: Vec<Vec<Vec<u8>>>,
    secondary: Vec<Vec<Vec<u8>>>,
}

impl FallbackRestoreKeys {
    fn new(table_meta: &TableMeta) -> Self {
        Self {
            pk: Vec::new(),
            unique: vec![Vec::new(); table_meta.unique_indexes.len()],
            secondary: vec![Vec::new(); table_meta.secondary_indexes.len()],
        }
    }
}

fn fallback_keys_for<'a>(
    fallback: &'a mut HashMap<RowId, FallbackRestoreKeys>,
    table_meta: &TableMeta,
    target: RowId,
) -> &'a mut FallbackRestoreKeys {
    fallback
        .entry(target)
        .or_insert_with(|| FallbackRestoreKeys::new(table_meta))
}

/// 幂等确保 `(key, row_id)` 在索引中恰存在一次：`search_all` 已包含该
/// 目标版本时跳过（按目标版本维度去重，不按 key 全局去重——保留同键多行
/// 合法条目）。
async fn ensure_index_entry(
    index: &crate::storage::btree::IndexManager,
    key: &[u8],
    row_id: RowId,
) -> Result<()> {
    if index.search_all(key).await?.contains(&row_id) {
        return Ok(());
    }
    index.insert(key, row_id).await
}

/// 表级中止清理：先读版本头求每个事务版本的存活还原目标（去重目标集合），
/// 再按索引类型精确清理指向事务版本的条目（确认在位后删除），随后按目标
/// tuple 幂等还原目标条目，最后统一 `mark_aborted`。终态与输入版本顺序无关。
async fn cleanup_table_versions(
    buffer_pool: &BufferPool,
    table_meta: &Arc<TableMeta>,
    tx_id: u64,
    ordered_versions: &[RowId],
) -> Result<()> {
    let unique_cols: Vec<Vec<usize>> = table_meta
        .unique_indexes
        .iter()
        .map(|entry| entry.columns.clone())
        .collect();

    let mut seen: HashSet<RowId> = HashSet::new();
    let versions: Vec<RowId> = ordered_versions
        .iter()
        .copied()
        .filter(|row_id| seen.insert(*row_id))
        .collect();

    // 阶段 1：在修改任何版本头/索引前解析每个事务版本的目标存活版本。
    let mut headers: Vec<(RowId, VersionHeader)> = Vec::with_capacity(versions.len());
    let mut targets: HashMap<RowId, Option<RowId>> = HashMap::new();
    let mut target_ids: Vec<RowId> = Vec::new();
    for &row_id in &versions {
        let header = buffer_pool.read_version_header(row_id).await?;
        let target = resolve_restore_target(buffer_pool, tx_id, header.next_version()).await?;
        if let Some(target) = target {
            if !target_ids.contains(&target) {
                target_ids.push(target);
            }
        }
        targets.insert(row_id, target);
        headers.push((row_id, header));
    }
    target_ids.sort_by_key(|row_id| (row_id.page_id, row_id.slot_id));

    // 阶段 2：逐索引类型清理指向事务版本的条目——PK 用
    // `delete_exact_rebalancing`，唯一/二级用 `delete_exact`，均先经
    // `search_all` 确认 `(key, v)` 在位（避开陈旧反向映射导致的 KeyNotFound）。
    let mut fallback: HashMap<RowId, FallbackRestoreKeys> = HashMap::new();
    for &row_id in &versions {
        let target = targets.get(&row_id).copied().flatten();
        let derived =
            read_version_index_keys(buffer_pool, table_meta, &unique_cols, row_id).await?;

        let mut pk_candidates: Vec<Vec<u8>> = Vec::new();
        if let Some(key) = table_meta.index_manager.find_key_by_row_id(row_id).await {
            push_index_key_candidate(&mut pk_candidates, &key);
        }
        if let Some((Some(key), _, _)) = derived.as_ref() {
            push_index_key_candidate(&mut pk_candidates, key);
        }
        for key in pk_candidates {
            if table_meta
                .index_manager
                .search_all(&key)
                .await?
                .contains(&row_id)
            {
                table_meta
                    .index_manager
                    .delete_exact_rebalancing(&key, row_id)
                    .await?;
                if let Some(target) = target {
                    let keys = fallback_keys_for(&mut fallback, table_meta, target);
                    push_index_key_candidate(&mut keys.pk, &key);
                }
            }
        }

        for (index_pos, entry) in table_meta.unique_indexes.iter().enumerate() {
            let mut candidates: Vec<Vec<u8>> = Vec::new();
            if let Some(key) = entry.index.find_key_by_row_id(row_id).await {
                push_index_key_candidate(&mut candidates, &key);
            }
            if let Some((_, uniques, _)) = derived.as_ref() {
                if let Some(Some(key)) = uniques.get(index_pos) {
                    push_index_key_candidate(&mut candidates, key);
                }
            }
            for key in candidates {
                if entry.index.search_all(&key).await?.contains(&row_id) {
                    entry.index.delete_exact(&key, row_id).await?;
                    if let Some(target) = target {
                        let keys = fallback_keys_for(&mut fallback, table_meta, target);
                        push_index_key_candidate(&mut keys.unique[index_pos], &key);
                    }
                }
            }
        }

        for (index_pos, sindex) in table_meta.secondary_indexes.iter().enumerate() {
            let mut candidates: Vec<Vec<u8>> = Vec::new();
            if let Some(key) = sindex.index.find_key_by_row_id(row_id).await {
                push_index_key_candidate(&mut candidates, &key);
            }
            if let Some((_, _, secondaries)) = derived.as_ref() {
                if let Some(Some(key)) = secondaries.get(index_pos) {
                    push_index_key_candidate(&mut candidates, key);
                }
            }
            for key in candidates {
                if sindex.index.search_all(&key).await?.contains(&row_id) {
                    sindex.index.delete_exact(&key, row_id).await?;
                    if let Some(target) = target {
                        let keys = fallback_keys_for(&mut fallback, table_meta, target);
                        push_index_key_candidate(&mut keys.secondary[index_pos], &key);
                    }
                }
            }
        }
    }

    // 阶段 3：去重目标逐索引幂等还原。目标 tuple 可解码时按派生键还原；
    // 不可解码时按阶段 2 记录的原反查键还原。
    for target in target_ids {
        match read_prev_index_keys(buffer_pool, table_meta, target).await? {
            Some((pk_key, unique_keys, secondary_keys)) => {
                if let Some(key) = pk_key {
                    ensure_index_entry(&table_meta.index_manager, &key, target).await?;
                }
                for (entry, key) in table_meta.unique_indexes.iter().zip(unique_keys) {
                    if let Some(key) = key {
                        ensure_index_entry(&entry.index, &key, target).await?;
                    }
                }
                for (sindex, key) in table_meta.secondary_indexes.iter().zip(secondary_keys) {
                    if let Some(key) = key {
                        ensure_index_entry(&sindex.index, &key, target).await?;
                    }
                }
            }
            None => {
                if let Some(keys) = fallback.get(&target) {
                    for key in &keys.pk {
                        ensure_index_entry(&table_meta.index_manager, key, target).await?;
                    }
                    for (entry, index_keys) in table_meta.unique_indexes.iter().zip(&keys.unique) {
                        for key in index_keys {
                            ensure_index_entry(&entry.index, key, target).await?;
                        }
                    }
                    for (sindex, index_keys) in
                        table_meta.secondary_indexes.iter().zip(&keys.secondary)
                    {
                        for key in index_keys {
                            ensure_index_entry(&sindex.index, key, target).await?;
                        }
                    }
                }
            }
        }
    }

    // 阶段 4：全部索引清理/还原完成后统一中和事务版本，避免先中和版本
    // 截断后续链回溯。
    for (row_id, header) in headers {
        update_version_header_in_data_page(buffer_pool, row_id, header.mark_aborted(), &[])
            .await?;
    }

    Ok(())
}

/// 数据链上由 `tx_id` 创建的版本（墓碑与其新版本）。
///
/// change 2026-10-24-open-defect-batch-storage-ddl-legacy-evidence
/// Iteration 001（ISS24）：放弃（语句 future 被丢弃）可能落在「写出版本槽」
/// 与「登记版本到事务管理器」之间——版本槽已经在链上（墓碑按其删除者的事务
/// 状态压制前驱版本），而事务管理器看不到它 ⇒ 中止清理无法中和它 ⇒ 被放弃
/// 的改写隐藏了它已开始改写的行、且其主键条目不再被还原。
///
/// 按**创建者事务 id**在链上找回这些版本，使中止清理覆盖完整。已登记的版本
/// 同样在链上（重复登记由调用方的集合去重），因此本函数只增不减。
///
/// 终止条件：沿 `next_page_id` 走链至 terminal（`next_page_id == 0`）为止；
/// 损坏页 / 越界页按既有页读错误面显式传播，不静默。链成环时按既有
/// `data_chain_status` / `heal_stale_tail` 的形态显式报错，不无限走查。
async fn versions_created_by(
    buffer_pool: &BufferPool,
    table_meta: &Arc<TableMeta>,
    tx_id: u64,
) -> Result<Vec<RowId>> {
    let mut found = Vec::new();
    let mut visited: HashSet<PageId> = HashSet::new();
    let mut page_id = Some(table_meta.data_page_head);
    while let Some(pid) = page_id {
        if !visited.insert(pid) {
            return Err(StorageError::Internal(format!(
                "data page chain cycle while scanning versions of tx {} for table '{}'",
                tx_id, table_meta.name
            )));
        }
        let (next_page, rids) = buffer_pool
            .with_page_data(pid, |data| -> Result<(u32, Vec<RowId>)> {
                let slotted = SlottedPageRef::new(data);
                // MS37 T17: 页头槽数越界 ⇒ 明确错误（取槽**之前**判；否则
                // 槽目录定位下溢 ⇒ 越界切片 panic ⇒ 进程 abort）。
                if slotted.slot_count_exceeds_capacity() {
                    return Err(corrupted_data_page_slot_count_error(
                        pid.0,
                        slotted.slot_count(),
                    ));
                }
                let mut rids = Vec::new();
                for index in 0..slotted.slot_count() {
                    let Some(slot) = slotted.get_slot(index) else {
                        continue;
                    };
                    // MS37 T3: 越界槽 ⇒ 明确错误（不得跳过——跳过 = 静默错读）。
                    let slot_data = slotted
                        .get_slot_data_checked(&slot)
                        .ok_or_else(|| corrupted_data_page_slot_error(pid.0, index, &slot))?;
                    if slot_data.len() < VersionHeader::SIZE {
                        continue;
                    }
                    let Some(vh) = VersionHeader::from_bytes(&slot_data[..VersionHeader::SIZE])
                    else {
                        continue;
                    };
                    if vh.create_tx_id() == tx_id {
                        rids.push(RowId::new(pid.0 as u32, slot.logical_id));
                    }
                }
                Ok((slotted.header().next_page_id, rids))
            })
            .await?;
        found.extend(rids);
        page_id = if next_page == 0 {
            None
        } else {
            Some(PageId(next_page as u64))
        };
    }
    Ok(found)
}

/// MS21 Iter000 (design D1)：单次页读 prev 版本 tuple 并派生其真实 PK 键
/// 与各唯一列键（目标还原沿用单次页读 + `wal::recovery::extract_index_keys`
/// 单一派生源，键派生规则零变化）。
///
/// MS21 Iter002 (T2-d/D7)：签名兼提各二级列键（与唯一键同一派生调用，
/// 无第二派生源）。
///
/// `Ok(None)`（派生不可得，调用方按原反查键回退）：
/// - slot 不可读（`SlotNotFound`，夹具/损坏态可达）；
/// - tuple 按表 schema 不可反序列化——直构夹具（`mvcc_abort_test` 等）的
///   条目键为手写字节、与 tuple 内容无关，该角落行为必须与变更前逐字节
///   一致。
///
/// 反序列化成功但键位 NULL / 不可键控 → `Ok(Some((None, …)))`：调用方跳过
/// 该键不插入。其余错误传播（与既有错误面同型）。
async fn read_prev_index_keys(
    buffer_pool: &BufferPool,
    table_meta: &Arc<TableMeta>,
    prev_row_id: RowId,
) -> Result<Option<DerivedIndexKeys>> {
    let unique_cols: Vec<Vec<usize>> = table_meta
        .unique_indexes
        .iter()
        .map(|entry| entry.columns.clone())
        .collect();

    let tuple =
        match read_tuple_from_data_page(buffer_pool, prev_row_id, |_, bytes| Ok(bytes.to_vec()))
            .await
        {
            Ok(tuple) => tuple,
            Err(StorageError::SlotNotFound(_)) => return Ok(None),
            Err(e) => return Err(e),
        };

    // MS21 Iter003 (T3-a/D9)：宽度感知校验——窄行（ADD COLUMN 前写入）是
    // 合法形态不再判失败；撕裂/错位行仍 None 回退。
    Ok(derive_index_keys_from_tuple(
        table_meta,
        &unique_cols,
        &tuple,
    ))
}

impl Default for TransactionManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{write_tuple_to_data_page, BufferPool, FileStorage, TableManager};
    use std::sync::Arc;
    use tempfile::tempdir;

    /// Create a test buffer pool for tests that need it
    fn create_test_buffer_pool() -> Arc<BufferPool> {
        let dir = tempdir().unwrap();
        let storage = Arc::new(FileStorage::open(&dir.path().join("test.db")).unwrap());
        Arc::new(BufferPool::new(10, storage).unwrap())
    }

    /// Create a test table for abort tests
    async fn create_test_table(buffer_pool: Arc<BufferPool>) -> Arc<TableMeta> {
        let storage = buffer_pool.storage().clone();
        let table_manager = TableManager::new(buffer_pool.clone(), storage)
            .await
            .unwrap();
        table_manager
            .create_table(
                "test_table",
                vec![("id".to_string(), crate::storage::ColumnType::Int)],
                "id",
            )
            .await
            .unwrap();
        table_manager.get_table("test_table").await.unwrap()
    }

    #[tokio::test]
    async fn test_transaction_begin() {
        let manager = TransactionManager::new();

        let tx = manager.begin().await;

        assert!(tx.id() > 0);
        assert_eq!(tx.state(), TransactionState::Active);
        assert!(tx.snapshot().tx_id() > 0);
    }

    #[tokio::test]
    async fn test_transaction_commit() {
        let manager = TransactionManager::new();
        let buffer_pool = create_test_buffer_pool();

        let tx = manager.begin().await;
        let tx_id = tx.id();

        manager.commit(tx, &buffer_pool).await.unwrap();

        // Verify transaction not in active list
        let active = manager.active_transactions().await;
        assert!(!active.contains(&tx_id));
    }

    #[tokio::test]
    async fn test_transaction_abort() {
        let manager = TransactionManager::new();
        let buffer_pool = create_test_buffer_pool();
        let table_meta = create_test_table(buffer_pool.clone()).await;

        let tx = manager.begin().await;
        let tx_id = tx.id();

        let tables = HashMap::from([("test_table".to_string(), table_meta)]);
        manager.abort(tx, &buffer_pool, &tables).await.unwrap();

        // Verify transaction not in active list
        let active = manager.active_transactions().await;
        assert!(!active.contains(&tx_id));
    }

    #[tokio::test]
    async fn test_transaction_multiple() {
        let manager = TransactionManager::new();
        let buffer_pool = create_test_buffer_pool();
        let table_meta = create_test_table(buffer_pool.clone()).await;

        let tx1 = manager.begin().await;
        let tx2 = manager.begin().await;
        let tx3 = manager.begin().await;

        // IDs should be unique and increasing
        assert!(tx1.id() < tx2.id());
        assert!(tx2.id() < tx3.id());

        // All three should be in active list
        let active = manager.active_transactions().await;
        assert!(active.contains(&tx1.id()));
        assert!(active.contains(&tx2.id()));
        assert!(active.contains(&tx3.id()));
        assert_eq!(active.len(), 3);

        // Commit tx1 and tx3, abort tx2
        manager.commit(tx1, &buffer_pool).await.unwrap();
        let tables = HashMap::from([("test_table".to_string(), table_meta)]);
        manager.abort(tx2, &buffer_pool, &tables).await.unwrap();
        manager.commit(tx3, &buffer_pool).await.unwrap();

        // Active list should be empty
        let active = manager.active_transactions().await;
        assert_eq!(active.len(), 0);
    }

    #[tokio::test]
    async fn test_transaction_snapshot_active_list() {
        let manager = TransactionManager::new();
        let buffer_pool = create_test_buffer_pool();
        let table_meta = create_test_table(buffer_pool.clone()).await;

        // Start two transactions
        let tx1 = manager.begin().await;
        let tx1_id = tx1.id();

        // tx1 should see empty active list (no prior active transactions)
        let snap1_active = tx1.snapshot().tx_id();
        assert_eq!(snap1_active, tx1_id);

        // Start tx2 after tx1
        let tx2 = manager.begin().await;
        let _tx2_id = tx2.id();

        // tx2's snapshot should include tx1 in active list
        // But our current snapshot implementation doesn't track active_ids separately from tx_id
        // The key property: tx2.is_visible(tx1_id, None) should be false (tx1 not committed)

        // Start tx3
        let tx3 = manager.begin().await;

        // Commit tx1
        manager.commit(tx1, &buffer_pool).await.unwrap();

        // tx2 and tx3 snapshots were taken before tx1 committed
        // They should still see tx1 as not visible (based on snapshot rules)

        let tables = HashMap::from([("test_table".to_string(), table_meta)]);
        manager.abort(tx2, &buffer_pool, &tables).await.unwrap();
        manager.commit(tx3, &buffer_pool).await.unwrap();
    }

    #[tokio::test]
    async fn test_double_commit_error() {
        let manager = TransactionManager::new();
        let buffer_pool = create_test_buffer_pool();

        let tx = manager.begin().await;
        manager.commit(tx, &buffer_pool).await.unwrap();

        // Second commit on same tx_id should fail
        // But we can't reuse the same tx object after commit (it was moved)
        // Test with a non-existent tx_id
        let result = manager.commit_by_id(999).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_tx_versions_initialization() {
        let manager = TransactionManager::new();
        // tx_versions should be empty initially
        assert!(manager.tx_versions().await.is_empty());
    }

    #[tokio::test]
    async fn test_record_version_single() {
        let manager = TransactionManager::new();
        let row_id = RowId::new(1, 0);
        manager.record_version(1, "t1", row_id).await;
        let versions = manager.get_tx_versions(1).await;
        assert!(versions.contains(&row_id));
        assert_eq!(versions.len(), 1);
    }

    #[tokio::test]
    async fn test_record_version_multiple() {
        let manager = TransactionManager::new();
        let row_id1 = RowId::new(1, 0);
        let row_id2 = RowId::new(2, 0);
        manager.record_version(1, "t1", row_id1).await;
        manager.record_version(1, "t1", row_id2).await;
        let versions = manager.get_tx_versions(1).await;
        assert!(versions.contains(&row_id1));
        assert!(versions.contains(&row_id2));
        assert_eq!(versions.len(), 2);
    }

    #[tokio::test]
    async fn test_record_version_multiple_tables() {
        let manager = TransactionManager::new();
        manager.record_version(1, "t1", RowId::new(1, 0)).await;
        manager.record_version(1, "t2", RowId::new(2, 0)).await;
        manager.record_version(1, "t1", RowId::new(3, 0)).await;

        // Union view keeps the legacy flat per-tx shape.
        let versions = manager.get_tx_versions(1).await;
        assert_eq!(versions.len(), 3);

        // Per-table view separates the two tables.
        let tables = manager.tx_version_tables(1).await;
        assert_eq!(tables.get("t1").unwrap().len(), 2);
        assert_eq!(tables.get("t2").unwrap().len(), 1);
    }

    #[tokio::test]
    async fn test_abort_cleanup_multi_table() {
        use crate::transaction::VersionHeader;

        let manager = TransactionManager::new();
        let buffer_pool = create_test_buffer_pool();
        let storage = buffer_pool.storage().clone();
        let table_manager = TableManager::new(buffer_pool.clone(), storage)
            .await
            .unwrap();
        for name in ["t1", "t2"] {
            table_manager
                .create_table(
                    name,
                    vec![("id".to_string(), crate::storage::ColumnType::Int)],
                    "id",
                )
                .await
                .unwrap();
        }
        let t1 = table_manager.get_table("t1").await.unwrap();
        let t2 = table_manager.get_table("t2").await.unwrap();

        let tx = manager.begin().await;
        let tx_id = tx.id();

        // One uncommitted insert per table, each registered in its index.
        let tuple = vec![0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
        let rid1 =
            write_tuple_to_data_page(&buffer_pool, &t1, &VersionHeader::new(tx_id, None), &tuple)
                .await
                .unwrap();
        let rid2 =
            write_tuple_to_data_page(&buffer_pool, &t2, &VersionHeader::new(tx_id, None), &tuple)
                .await
                .unwrap();
        manager.record_version(tx_id, "t1", rid1).await;
        manager.record_version(tx_id, "t2", rid2).await;
        t1.index_manager.insert(b"1", rid1).await.unwrap();
        t2.index_manager.insert(b"2", rid2).await.unwrap();

        let metas = HashMap::from([
            ("t1".to_string(), t1.clone()),
            ("t2".to_string(), t2.clone()),
        ]);
        manager.abort(tx, &buffer_pool, &metas).await.unwrap();

        // Both index entries are rolled back; version bookkeeping is cleared.
        assert_eq!(t1.index_manager.search(b"1").await.unwrap(), None);
        assert_eq!(t2.index_manager.search(b"2").await.unwrap(), None);
        assert!(manager.get_tx_versions(tx_id).await.is_empty());

        // Both aborted versions are tombstoned so snapshot-less scans skip
        // them (no residue after rollback).
        assert!(buffer_pool
            .read_version_header(rid1)
            .await
            .unwrap()
            .is_deleted());
        assert!(buffer_pool
            .read_version_header(rid2)
            .await
            .unwrap()
            .is_deleted());
    }

    #[tokio::test]
    async fn test_abort_cleanup_missing_table_meta_errors() {
        use crate::transaction::VersionHeader;

        let manager = TransactionManager::new();
        let buffer_pool = create_test_buffer_pool();
        let table_meta = create_test_table(buffer_pool.clone()).await;

        let tx = manager.begin().await;
        let tx_id = tx.id();
        let tuple = vec![0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
        let rid = write_tuple_to_data_page(
            &buffer_pool,
            &table_meta,
            &VersionHeader::new(tx_id, None),
            &tuple,
        )
        .await
        .unwrap();
        manager.record_version(tx_id, "test_table", rid).await;

        // No meta resolved for the recorded table: abort must surface an
        // error instead of silently leaving a dangling index entry.
        let empty = HashMap::new();
        let err = manager.abort(tx, &buffer_pool, &empty).await.unwrap_err();
        assert!(err.to_string().contains("test_table"), "got: {}", err);
    }

    #[tokio::test]
    async fn test_get_tx_versions_empty() {
        let manager = TransactionManager::new();
        let versions = manager.get_tx_versions(999).await;
        assert!(versions.is_empty());
    }

    // MS09 Iter000 001-replan (T6-R3/D10): after recovery hands the max used
    // tx id to the allocator, `current_tx_id` reflects the watermark and the
    // next begun transaction gets an id strictly above every recovered id.

    #[tokio::test]
    async fn test_advance_past_reflected_in_current_and_next_begin() {
        let manager = TransactionManager::new();
        assert_eq!(manager.current_tx_id(), 0);

        manager.advance_past(42);
        assert_eq!(manager.current_tx_id(), 42);

        let tx = manager.begin().await;
        assert_eq!(tx.id(), 43);
    }

    // MS68 Iteration 000（T1）：每事务账面（begin 快照 + begin write epoch）
    // 在全部事务终结路径上移除——commit / commit_by_id / abort_by_id。

    #[tokio::test]
    async fn tx_serial_context_removed_on_commit_and_abort() {
        let manager = TransactionManager::new();
        let buffer_pool = create_test_buffer_pool();
        let table_meta = create_test_table(buffer_pool.clone()).await;
        let tables = HashMap::from([("test_table".to_string(), table_meta)]);

        let tx = manager.begin().await;
        let tx_id = tx.id();
        assert!(
            manager.tx_snapshot(tx_id).await.is_some(),
            "begin must record the transaction's snapshot"
        );
        manager.commit(tx, &buffer_pool).await.unwrap();
        assert!(
            manager.tx_snapshot(tx_id).await.is_none(),
            "commit must drop the transaction ledger entry"
        );

        let tx = manager.begin().await;
        let tx_id = tx.id();
        assert!(manager.tx_snapshot(tx_id).await.is_some());
        manager.abort(tx, &buffer_pool, &tables).await.unwrap();
        assert!(
            manager.tx_snapshot(tx_id).await.is_none(),
            "abort must drop the transaction ledger entry"
        );

        let tx = manager.begin().await;
        let tx_id = tx.id();
        assert!(manager.tx_snapshot(tx_id).await.is_some());
        manager.commit_by_id(tx_id).await.unwrap();
        assert!(
            manager.tx_snapshot(tx_id).await.is_none(),
            "commit_by_id must drop the transaction ledger entry"
        );
    }

    /// write epoch 只在该事务记录过版本且成功移出活跃集时 +1：只读提交、
    /// 中止与未记录版本的离开都不递增；组路径的 `commit_by_id` 同规则。
    #[tokio::test]
    async fn write_epoch_advances_only_for_versioned_commits() {
        use crate::transaction::VersionHeader;

        let manager = TransactionManager::new();
        let buffer_pool = create_test_buffer_pool();
        let table_meta = create_test_table(buffer_pool.clone()).await;
        let tables = HashMap::from([("test_table".to_string(), table_meta.clone())]);
        let tuple = vec![0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];

        assert_eq!(manager.write_epoch().await, 0);

        // Read-only commit: nothing recorded, epoch stays.
        let tx = manager.begin().await;
        manager.commit(tx, &buffer_pool).await.unwrap();
        assert_eq!(manager.write_epoch().await, 0);

        // Abort with a recorded version: abort is not a commit.
        let tx = manager.begin().await;
        let tx_id = tx.id();
        let rid = write_tuple_to_data_page(
            &buffer_pool,
            &table_meta,
            &VersionHeader::new(tx_id, None),
            &tuple,
        )
        .await
        .unwrap();
        manager.record_version(tx_id, "test_table", rid).await;
        manager.abort(tx, &buffer_pool, &tables).await.unwrap();
        assert_eq!(manager.write_epoch().await, 0);

        // Versioned commit: epoch advances.
        let tx = manager.begin().await;
        let tx_id = tx.id();
        let rid = write_tuple_to_data_page(
            &buffer_pool,
            &table_meta,
            &VersionHeader::new(tx_id, None),
            &tuple,
        )
        .await
        .unwrap();
        manager.record_version(tx_id, "test_table", rid).await;
        manager.commit(tx, &buffer_pool).await.unwrap();
        assert_eq!(manager.write_epoch().await, 1);

        // Group-member path (`commit_by_id`) advances under the same rule.
        let tx = manager.begin().await;
        let tx_id = tx.id();
        let rid = write_tuple_to_data_page(
            &buffer_pool,
            &table_meta,
            &VersionHeader::new(tx_id, None),
            &tuple,
        )
        .await
        .unwrap();
        manager.record_version(tx_id, "test_table", rid).await;
        manager
            .commit_mark_versions(tx_id, &buffer_pool)
            .await
            .unwrap();
        manager.commit_by_id(tx_id).await.unwrap();
        assert_eq!(manager.write_epoch().await, 2);
    }

    /// MS69 T3（ISS86）：组提交成员路径 `commit_by_id` 成功终结后清理
    /// `tx_versions`（与 commit/abort_by_id 同序）；不存在 id 仍返回
    /// NotFound 且不改动账目。
    #[tokio::test]
    async fn commit_by_id_clears_tx_versions() {
        let manager = TransactionManager::new();
        let tx = manager.begin().await;
        let tx_id = tx.id();
        manager
            .record_version(tx_id, "test_table", RowId::new(1, 0))
            .await;
        assert!(manager.tx_versions().await.contains_key(&tx_id));
        assert!(!manager.get_tx_versions(tx_id).await.is_empty());
        assert!(manager.tx_snapshot(tx_id).await.is_some());

        manager.commit_by_id(tx_id).await.unwrap();

        assert!(manager.active_transactions().await.is_empty());
        assert!(
            manager.tx_versions().await.is_empty(),
            "commit_by_id must clear the transaction's tx_versions entry"
        );
        assert!(manager.get_tx_versions(tx_id).await.is_empty());
        assert!(manager.tx_snapshot(tx_id).await.is_none());

        let err = manager.commit_by_id(tx_id).await.unwrap_err();
        assert!(
            matches!(err, StorageError::Transaction(TransactionError::NotFound(id)) if id == tx_id),
            "missing id must keep the NotFound error, got {err:?}"
        );
        assert!(
            manager.tx_versions().await.is_empty(),
            "the NotFound path must not touch tx_versions"
        );
    }

    /// 构造一个含 PK + UNIQUE + 二级三棵树的真实表，并写入链 S ← U ← T：
    /// S 已提交存活；U 为本事务更新版本（next = S，索引先指 U）；T 为同事务
    /// 删除墓碑（next = U，条目已随删除清空）。返回 (dir, pool, meta, S, U, T)。
    async fn build_update_delete_cleanup_fixture() -> (
        tempfile::TempDir,
        Arc<BufferPool>,
        Arc<TableMeta>,
        RowId,
        RowId,
        RowId,
    ) {
        use crate::storage::page_format::{compute_tuple_size, serialize_tuple};
        use crate::storage::ColumnType;
        use crate::transaction::VersionHeader;

        let dir = tempdir().unwrap();
        let storage = Arc::new(FileStorage::open(&dir.path().join("order.db")).unwrap());
        let buffer_pool = Arc::new(BufferPool::new(16, storage.clone()).unwrap());
        let table_manager = TableManager::new(buffer_pool.clone(), storage)
            .await
            .unwrap();
        table_manager
            .create_table_with_constraints(
                "t",
                vec![
                    ("id".to_string(), ColumnType::Int, false, false, None),
                    ("code".to_string(), ColumnType::Int, false, true, None),
                    ("tag".to_string(), ColumnType::Int, false, false, None),
                ],
                "id",
                true,
                false,
                Vec::new(),
                Vec::new(),
                Vec::new(),
            )
            .await
            .unwrap();
        let bp = buffer_pool.clone();
        let secondary = Arc::new(
            tokio::task::spawn_blocking(move || crate::storage::btree::IndexManager::new(bp))
                .await
                .unwrap()
                .unwrap(),
        );
        table_manager
            .register_secondary_index("t", "it", 2, 0, Vec::new(), secondary)
            .await
            .unwrap();
        let meta = table_manager.get_table("t").await.unwrap();

        let schema = vec![ColumnType::Int, ColumnType::Int, ColumnType::Int];
        let encode = |values: [i64; 3]| {
            let values = vec![
                crate::executor::Value::Int(values[0]),
                crate::executor::Value::Int(values[1]),
                crate::executor::Value::Int(values[2]),
            ];
            let mut buf = vec![0u8; compute_tuple_size(&values, &schema)];
            serialize_tuple(&values, &schema, &mut buf).unwrap();
            buf
        };
        let key = |v: i64| v.to_be_bytes().to_vec();
        let pk_key = key(1);
        let unique_old = key(10);
        let unique_new = key(20);
        let secondary_old = key(100);
        let secondary_new = key(200);

        let s_rid = write_tuple_to_data_page(
            &buffer_pool,
            &meta,
            &VersionHeader::new(1, Some(1)),
            &encode([1, 10, 100]),
        )
        .await
        .unwrap();
        meta.index_manager.insert(&pk_key, s_rid).await.unwrap();
        meta.unique_indexes[0]
            .index
            .insert(&unique_old, s_rid)
            .await
            .unwrap();
        meta.secondary_indexes[0]
            .index
            .insert(&secondary_old, s_rid)
            .await
            .unwrap();

        let u_rid = write_tuple_to_data_page(
            &buffer_pool,
            &meta,
            &VersionHeader::new(2, None).with_next_version(s_rid),
            &encode([1, 20, 200]),
        )
        .await
        .unwrap();
        meta.index_manager
            .delete_exact_rebalancing(&pk_key, s_rid)
            .await
            .unwrap();
        meta.index_manager.insert(&pk_key, u_rid).await.unwrap();
        meta.unique_indexes[0]
            .index
            .delete_exact(&unique_old, s_rid)
            .await
            .unwrap();
        meta.unique_indexes[0]
            .index
            .insert(&unique_new, u_rid)
            .await
            .unwrap();
        meta.secondary_indexes[0]
            .index
            .delete_exact(&secondary_old, s_rid)
            .await
            .unwrap();
        meta.secondary_indexes[0]
            .index
            .insert(&secondary_new, u_rid)
            .await
            .unwrap();

        let t_rid = write_tuple_to_data_page(
            &buffer_pool,
            &meta,
            &VersionHeader::new(2, None)
                .with_next_version(u_rid)
                .mark_deleted(),
            &[],
        )
        .await
        .unwrap();
        meta.index_manager
            .delete_exact_rebalancing(&pk_key, u_rid)
            .await
            .unwrap();
        meta.unique_indexes[0]
            .index
            .delete_exact(&unique_new, u_rid)
            .await
            .unwrap();
        meta.secondary_indexes[0]
            .index
            .delete_exact(&secondary_new, u_rid)
            .await
            .unwrap();

        (dir, buffer_pool, meta, s_rid, u_rid, t_rid)
    }

    /// T11 确定性顺序测试：同一 U←T 版本链分别以 [U,T]、[T,U]、[U,U,T]
    /// 显式顺序驱动表级清理，终态必须一致（三棵树各恰一条指向 S；U/T 均
    /// 中和为 aborted；S 保持存活）。不依赖 HashSet 种子或重复进程运行。
    #[tokio::test]
    async fn cleanup_table_versions_is_order_independent_for_update_delete_chain() {
        let orders: [&[u8]; 3] = [&[0, 1], &[1, 0], &[0, 0, 1]];
        let pk_key = 1i64.to_be_bytes().to_vec();
        let unique_key = 10i64.to_be_bytes().to_vec();
        let secondary_key = 100i64.to_be_bytes().to_vec();

        for order in orders {
            let (_dir, buffer_pool, meta, s_rid, u_rid, t_rid) =
                build_update_delete_cleanup_fixture().await;
            let ordered: Vec<RowId> = order
                .iter()
                .map(|&role| if role == 0 { u_rid } else { t_rid })
                .collect();

            cleanup_table_versions(&buffer_pool, &meta, 2, &ordered)
                .await
                .unwrap();

            assert_eq!(
                meta.index_manager.search_all(&pk_key).await.unwrap(),
                vec![s_rid],
                "order {order:?}: PK search_all must point only at S"
            );
            assert_eq!(
                meta.unique_indexes[0]
                    .index
                    .search_all(&unique_key)
                    .await
                    .unwrap(),
                vec![s_rid],
                "order {order:?}: UNIQUE search_all must point only at S"
            );
            assert_eq!(
                meta.secondary_indexes[0]
                    .index
                    .search_all(&secondary_key)
                    .await
                    .unwrap(),
                vec![s_rid],
                "order {order:?}: secondary search_all must point only at S"
            );
            assert_eq!(
                meta.index_manager.scan_all().await.unwrap(),
                vec![(pk_key.clone(), s_rid)],
                "order {order:?}: PK tree must hold one surviving entry"
            );
            assert_eq!(
                meta.unique_indexes[0].index.scan_all().await.unwrap(),
                vec![(unique_key.clone(), s_rid)],
                "order {order:?}: UNIQUE tree must hold one surviving entry"
            );
            assert_eq!(
                meta.secondary_indexes[0].index.scan_all().await.unwrap(),
                vec![(secondary_key.clone(), s_rid)],
                "order {order:?}: secondary tree must hold one surviving entry"
            );
            for aborted in [u_rid, t_rid] {
                let header = buffer_pool.read_version_header(aborted).await.unwrap();
                assert!(
                    header.is_deleted(),
                    "order {order:?}: aborted version {aborted} must be deleted"
                );
                assert_eq!(
                    header.create_tx_id(),
                    0,
                    "order {order:?}: aborted version {aborted} must carry create_tx_id 0"
                );
            }
            let surviving = buffer_pool.read_version_header(s_rid).await.unwrap();
            assert!(!surviving.is_deleted(), "S must remain visible");
            assert_eq!(surviving.create_tx_id(), 1);
            assert_eq!(surviving.commit_tx_id(), Some(1));
        }
    }
}
