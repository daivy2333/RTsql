//! Index scan executor - primary key lookup

use crate::diagnostics::{record_stage, stage_instant, Module};
use crate::executor::apply_projection;
use crate::executor::{ExecResult, Executor, Value};
use crate::storage::page_format::{deserialize_row, ColumnType};
use crate::storage::{read_tuple_from_data_page, BufferPool, Result, TableMeta};
use crate::transaction::Snapshot;
use std::sync::Arc;

pub struct IndexScanExecutor {
    table_meta: Arc<TableMeta>,
    buffer_pool: Arc<BufferPool>,
    key: Vec<u8>,
    schema: Vec<ColumnType>,
    snapshot: Option<Snapshot>,
    /// MS10-T01 Iter001: output projection (empty = identity).
    projection: Vec<usize>,
    /// MS66（D4）：键位等值探测值。`Some` 时执行器 `search_all` 取全部候选
    /// RowId，逐个读回可见行并按 `Value::equals` 比对键位值，只返回匹配行
    /// （哈希派生键下同键可有多行，不核验会返回错行）。`None` = 直呼构造的
    /// 旧形态（单候选返回，不核验）。
    pk_probe: Option<Value>,
    /// MS66（D4）：核验形态下待输出的匹配行（构造期一次收集，逐 `next()`
    /// 产出——与 `ScanExecutor` 的外部物化形状一致）。
    results: Vec<Vec<Value>>,
    result_index: usize,
    executed: bool,
}

impl IndexScanExecutor {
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
            pk_probe: None,
            results: Vec::new(),
            result_index: 0,
            executed: false,
        }
    }

    /// MS66（D4）：装配键位等值探测值（pipeline 计划臂从
    /// `IndexScanNode.pk_probe` 注入；直呼构造缺省 `None`，行为不变）。
    pub fn with_pk_probe(mut self, probe: Option<Value>) -> Self {
        self.pk_probe = probe;
        self
    }

    /// MS10-T01 Iter001: narrow the produced row to the given full-schema
    /// column indices (empty = identity, the `new()` default). Applied after
    /// MVCC visibility resolution on the full-schema row.
    pub fn with_projection(mut self, projection: Vec<usize>) -> Self {
        self.projection = projection;
        self
    }

    /// 读回候选 RowId 的可见全宽行（快照臂走可见版本解析，非快照臂读当前
    /// 槽；全部版本不可见返回 `None`）。MS21 Iter003 (T3-a/D9)：width-aware
    /// read-back + DEFAULT overlay。
    async fn read_row_values(
        &self,
        row_id: crate::storage::RowId,
    ) -> Result<Option<Vec<Value>>> {
        if let Some(snapshot) = &self.snapshot {
            self.buffer_pool
                .find_visible_version(row_id, snapshot, |bytes| {
                    deserialize_row(bytes, &self.schema, &self.table_meta.defaults)
                })
                .await
        } else {
            read_tuple_from_data_page(&self.buffer_pool, row_id, |_vh, bytes| {
                deserialize_row(bytes, &self.schema, &self.table_meta.defaults)
            })
            .await
            .map(Some)
        }
    }
}

#[async_trait::async_trait]
impl Executor for IndexScanExecutor {
    async fn next(&mut self) -> Result<Option<ExecResult>> {
        // change 2026-10-24-open-defect-batch-storage-ddl-legacy-evidence
        // Iteration 003（design D7 / ISS25）：在途窄化的表被读 ⇒ **明确拒绝**
        // ——不得返回按位置错位的值，也不得静默返回空结果。检查在 `executed`
        // 置位之前：拒绝后重试仍是同一拒绝。
        self.table_meta.narrowing.ensure_readable()?;
        if self.executed {
            if self.result_index < self.results.len() {
                let values = self.results[self.result_index].clone();
                self.result_index += 1;
                return Ok(Some(ExecResult::Row(values)));
            }
            return Ok(None);
        }

        self.executed = true;

        let start = stage_instant();
        match &self.pk_probe {
            Some(probe) => {
                // MS66（D4）：search_all 取全部候选，逐候选读回可见行并按
                // `Value::equals` 比对键位值，只返回匹配行。
                let row_ids = self.table_meta.index_manager.search_all(&self.key).await?;
                if let Some(start) = start {
                    record_stage(Module::Index, "index_manager_search", start.elapsed());
                }
                for row_id in row_ids {
                    let Some(values) = self.read_row_values(row_id).await? else {
                        continue; // all versions invisible
                    };
                    if values
                        .get(self.table_meta.pk_index)
                        .is_some_and(|stored| stored.equals(probe))
                    {
                        self.results
                            .push(apply_projection(&self.projection, values));
                    }
                }
            }
            None => {
                // 旧形态：单候选返回，不核验（直呼构造的行为逐字节保持）。
                let row_id = self.table_meta.index_manager.search(&self.key).await?;
                if let Some(start) = start {
                    record_stage(Module::Index, "index_manager_search", start.elapsed());
                }
                if let Some(id) = row_id {
                    if let Some(values) = self.read_row_values(id).await? {
                        self.results
                            .push(apply_projection(&self.projection, values));
                    }
                }
            }
        }

        if self.result_index < self.results.len() {
            let values = self.results[self.result_index].clone();
            self.result_index += 1;
            Ok(Some(ExecResult::Row(values)))
        } else {
            Ok(None)
        }
    }
}
