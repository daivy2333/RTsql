//! Index scan executor for non-unique indexes - returns all matching rows

use crate::diagnostics::{record_stage, stage_instant, Module};
use crate::executor::apply_projection;
use crate::executor::{key_columns_match, ExecResult, Executor, SecondaryEqualityProbe, Value};
use crate::storage::btree::IndexManager;
use crate::storage::page_format::{deserialize_row, ColumnType, RowId};
use crate::storage::{read_tuple_from_data_page, BufferPool, Result, TableMeta};
use crate::transaction::Snapshot;
use std::sync::Arc;

pub struct IndexScanAllExecutor {
    table_meta: Arc<TableMeta>,
    buffer_pool: Arc<BufferPool>,
    key: Vec<u8>,
    schema: Vec<ColumnType>,
    snapshot: Option<Snapshot>,
    /// MS10-T01 Iter001: output projection (empty = identity).
    projection: Vec<usize>,
    /// MS21 Iter002 (T2-g/D6): the secondary index tree to search. `None`
    /// (the `new()` default) keeps the PK-tree search — every pre-existing
    /// construction path is byte-for-byte unchanged.
    index: Option<Arc<IndexManager>>,
    /// MS66 Iter003 (D4)：二级索引等值核验探针。`None`（`new()` 缺省）保持
    /// 既有直接返回行为；`Some` 时每个可见候选按键列值清单核验后才返回。
    probe: Option<SecondaryEqualityProbe>,
    row_ids: Vec<RowId>,
    current_idx: usize,
    initialized: bool,
}

impl IndexScanAllExecutor {
    pub fn new(
        table_meta: Arc<TableMeta>,
        buffer_pool: Arc<BufferPool>,
        key: Vec<u8>,
        snapshot: Option<Snapshot>,
    ) -> Self {
        let schema: Vec<ColumnType> = table_meta
            .columns
            .iter()
            .map(|(_, ct)| ct.clone())
            .collect();
        Self {
            table_meta,
            buffer_pool,
            key,
            schema,
            snapshot,
            projection: Vec::new(),
            index: None,
            probe: None,
            row_ids: Vec::new(),
            current_idx: 0,
            initialized: false,
        }
    }

    /// MS10-T01 Iter001: narrow produced rows to the given full-schema column
    /// indices (empty = identity, the `new()` default).
    pub fn with_projection(mut self, projection: Vec<usize>) -> Self {
        self.projection = projection;
        self
    }

    /// MS21 Iter002 (T2-g/D6): search a registered secondary index tree
    /// instead of the PK tree. The pipeline resolves the plan node's index
    /// name against `TableMeta.secondary_indexes` before calling this.
    pub fn with_index_manager(mut self, index: Arc<IndexManager>) -> Self {
        self.index = Some(index);
        self
    }

    /// MS66 Iter003（D4）：装配二级索引等值核验探针（pipeline 计划臂从
    /// `IndexScanAllNode.secondary_probe` 注入；直呼构造缺省 `None`，行为
    /// 不变）。核验对世代统一执行，不按碰撞可能性分支。
    pub fn with_secondary_probe(mut self, probe: Option<SecondaryEqualityProbe>) -> Self {
        self.probe = probe;
        self
    }
}

#[async_trait::async_trait]
impl Executor for IndexScanAllExecutor {
    async fn next(&mut self) -> Result<Option<ExecResult>> {
        // change 2026-10-24-open-defect-batch-storage-ddl-legacy-evidence
        // Iteration 003（design D7 / ISS25）：在途窄化的表被读 ⇒ **明确拒绝**
        // ——不得返回按位置错位的值，也不得静默返回空结果。检查在初始化之前：
        // 拒绝后重试仍是同一拒绝。
        self.table_meta.narrowing.ensure_readable()?;
        // Lazy initialization: execute search-all on first call
        if !self.initialized {
            let search_tree: &Arc<IndexManager> = self
                .index
                .as_ref()
                .unwrap_or(&self.table_meta.index_manager);
            let start = stage_instant();
            self.row_ids = search_tree.search_all(&self.key).await?;
            if let Some(start) = start {
                record_stage(Module::Index, "index_manager_search_all", start.elapsed());
            }
            self.initialized = true;
        }

        // Iterate through all RowIds, returning visible versions
        while self.current_idx < self.row_ids.len() {
            let row_id = self.row_ids[self.current_idx];
            self.current_idx += 1;

            // MVCC visibility check (reuse IndexScanExecutor logic)
            let values_opt = if let Some(ref snapshot) = self.snapshot {
                // M36 closure path; MS21 Iter003 (T3-a/D9): width-aware
                // read-back + DEFAULT overlay so ADD COLUMN narrow rows
                // materialize at full schema width.
                self.buffer_pool
                    .find_visible_version(row_id, snapshot, |bytes| {
                        deserialize_row(bytes, &self.schema, &self.table_meta.defaults)
                    })
                    .await?
            } else {
                // M36 closure path; MS21 Iter003 (T3-a/D9): width-aware
                // read-back + DEFAULT overlay.
                let values = read_tuple_from_data_page(&self.buffer_pool, row_id, |_vh, bytes| {
                    deserialize_row(bytes, &self.schema, &self.table_meta.defaults)
                })
                .await?;
                Some(values)
            };
            let Some(values) = values_opt else {
                continue; // all versions invisible: skip to next RowId
            };

            // MS66 Iter003 (D4)：候选回表核验——键列值清单与探针按
            // `key_columns_match` 比对，只返回一致的行（哈希派生键下同键
            // 可有多行，碰撞值由此不误增；`None` 保持既有行为）。
            if let Some(probe) = &self.probe {
                let stored: Vec<Value> = probe
                    .column_positions
                    .iter()
                    .filter_map(|&position| values.get(position).cloned())
                    .collect();
                if !key_columns_match(&stored, &probe.probe_values) {
                    continue;
                }
            }

            return Ok(Some(ExecResult::Row(apply_projection(
                &self.projection,
                values,
            ))));
        }

        Ok(None) // All RowIds processed
    }
}
