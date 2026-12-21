//! Delete executor - delete by key

use crate::executor::{ExecResult, Executor, Value};
use crate::storage::btree::IndexManager;
use crate::storage::data::TableManager;
use crate::storage::page_format::{deserialize_row, ColumnType};
use crate::storage::{
    read_tuple_from_data_page, update_version_header_in_data_page, write_tuple_to_data_page,
    BufferPool, PageId, Result, RowId, StorageError, TableMeta,
};
use crate::transaction::{Snapshot, TransactionManager, VersionHeader};
use crate::wal::{WALBuffer, WalRecord};
use std::sync::Arc;

pub struct DeleteExecutor {
    table_meta: Arc<TableMeta>,
    buffer_pool: Arc<BufferPool>,
    tx_manager: Arc<TransactionManager>,
    /// MS65 Iter001（T6）：语句级资源注入（pipeline 计划臂；直呼构造缺省
    /// `None`——无 FK 消费者枚举面，行为不变）。
    table_manager: Option<Arc<TableManager>>,
    /// 定位键；`None` ＝ 无 WHERE 全表形态（change 2026-10-04-external-review-gaps
    /// T6——`scan_all` 枚举 + 逐行复用既有单行逻辑）
    key: Option<Vec<u8>>,
    /// MS66（T15/D4）：键位等值探测值。`Some` 时定位走 `search_all` 全候选 +
    /// 回表按键位值核验，只删值匹配行；`None` ＝ 直呼构造的旧形态（首候选
    /// 定位，行为不变）。
    pk_probe: Option<Value>,
    tx_id: u64,
    executed: bool,
    wal_buffer: Option<Arc<WALBuffer>>,
    /// MS69 T1：语句快照（pipeline 计划臂注入；直呼构造缺省 `None` 保持既有
    /// 最新槽语义——`Some` 时按版本链解析快照可见版本）。
    snapshot: Option<Snapshot>,
}

impl DeleteExecutor {
    pub fn new(
        table_meta: Arc<TableMeta>,
        buffer_pool: Arc<BufferPool>,
        tx_manager: Arc<TransactionManager>,
        key: Option<Vec<u8>>,
        tx_id: u64,
        wal_buffer: Option<Arc<WALBuffer>>,
    ) -> Self {
        Self {
            table_meta,
            table_manager: None,
            buffer_pool,
            tx_manager,
            key,
            pk_probe: None,
            tx_id,
            executed: false,
            wal_buffer,
            snapshot: None,
        }
    }

    /// MS66（T15/D4）：装配键位等值探测值（pipeline 计划臂从
    /// `DeleteNode.pk_probe` 注入；直呼构造缺省 `None`，行为不变）。
    pub fn with_pk_probe(mut self, probe: Option<Value>) -> Self {
        self.pk_probe = probe;
        self
    }

    /// MS65 Iter001（T6）：装配语句级 `TableManager`（pipeline 计划臂注入；
    /// FK 消费者反查与处置段的子表执行器装配都经它）。直呼构造缺省
    /// `None`——无 FK 消费者枚举面（有消费者的表只经 pipeline 路径删除）。
    pub fn with_table_manager(mut self, table_manager: Arc<TableManager>) -> Self {
        self.table_manager = Some(table_manager);
        self
    }

    /// MS69 T1：装配语句快照（pipeline 计划臂注入；直呼构造缺省 `None`
    /// 保持既有最新槽行为）。
    pub fn with_snapshot(mut self, snapshot: Option<Snapshot>) -> Self {
        self.snapshot = snapshot;
        self
    }

    /// MS23 Iteration 001 (2.7/D7): extract the deleted row's UNIQUE column
    /// keys from the row's data-page slot, before the tombstone write.
    /// Best-effort like the PK path: an unreadable slot (SlotNotFound
    /// tolerance, test fixtures) yields no keys and the unique deletions are
    /// skipped. NULL values never have entries (no key).
    ///
    /// MS21 Iter002 (T2-d/D7): 同一次 tuple 反序列化兼提各二级列键（与唯一
    /// 键同一派生趟；条目清理由调用方以 `delete_exact` 执行——重复键并存下
    /// `delete(key)` 歧义原语禁用）。
    async fn unique_keys_of_row(
        &self,
        rid: RowId,
    ) -> Result<(
        Vec<(Arc<IndexManager>, Vec<u8>)>,
        Vec<(Arc<IndexManager>, Vec<u8>)>,
    )> {
        if self.table_meta.unique_indexes.is_empty() && self.table_meta.secondary_indexes.is_empty()
        {
            return Ok((Vec::new(), Vec::new()));
        }
        let tuple =
            match read_tuple_from_data_page(&self.buffer_pool, rid, |_, bytes| Ok(bytes.to_vec()))
                .await
            {
                Ok(bytes) => bytes,
                Err(StorageError::SlotNotFound(_)) => return Ok((Vec::new(), Vec::new())),
                Err(e) => return Err(e),
            };
        let schema: Vec<ColumnType> = self
            .table_meta
            .columns
            .iter()
            .map(|(_, ct)| ct.clone())
            .collect();
        // MS21 Iter003 (T3-a/D9): width-aware read-back + DEFAULT overlay
        // ——窄行的键派生（含尾列二级索引的 DEFAULT 键）与扫描读回同源。
        //
        // change 2026-10-24-open-defect-batch-storage-ddl-legacy-evidence
        // Iteration 003（design D7 / ISS25）：在途窄化的表被读 ⇒ **明确拒绝**
        // ——DML 的旧行读取不得按位置解码出错位的值。
        self.table_meta.narrowing.ensure_readable()?;
        let values = deserialize_row(&tuple, &schema, &self.table_meta.defaults)?;
        let mut keys = Vec::new();
        for entry in &self.table_meta.unique_indexes {
            // MS66 Iter002（D4）：按键列清单派生提取（NULL 无条目自然跳过；
            // INT 单列派生与 to_key 逐字节一致）。
            if let Some(key) =
                super::insert::derive_unique_key(&self.table_meta, &entry.columns, &values)
            {
                keys.push((entry.index.clone(), key.as_bytes().to_vec()));
            }
        }
        let mut secondary_keys = Vec::new();
        for sindex in &self.table_meta.secondary_indexes {
            if let Some(key) = sindex.derive_key(&schema, &values) {
                secondary_keys.push((sindex.index.clone(), key.as_bytes().to_vec()));
            }
        }
        Ok((keys, secondary_keys))
    }
}

#[async_trait::async_trait]
impl Executor for DeleteExecutor {
    async fn next(&mut self) -> Result<Option<ExecResult>> {
        if self.executed {
            return Ok(None);
        }

        self.executed = true;

        // change 2026-10-04-external-review-gaps T6：单行形态（Some）走定位
        // 路径（MS66 T15：探测值在位时定位核验只删值匹配行）；全表形态
        // （None）以 `scan_all()` 枚举**语句开始时点**的全部索引条目（与单行
        // 同源的可见性快照），按**条目自身 rid** 逐行应用——不按键重查（碰撞
        // 键的第二个条目按键重查会重复定位首候选行），行数汇总为
        // affected_rows。语句中途失败沿 DML 根事务包裹整体回滚。
        //
        // MS65 Iter001（T6，design D7）：FK 消费者在场（`table_manager` 注入
        // 且反查非空）→ 两段纪律——检查段（受影响行被引用列值集合物化 →
        // `check_parent_mutation`：RESTRICT/NO ACTION 引用行集合非空 → 23503
        // 点名零副作用）先于本语句任何写；既有删除路径照常执行；处置段
        //（级联删除波次 / SET NULL，`dispose_parent_mutation`）在删除写之后
        // 推进。无消费者（含直呼构造 `table_manager: None`）逐字节既有路径。
        let consumers = match &self.table_manager {
            Some(tm) => tm.referencing_foreign_keys(&self.table_meta.name).await,
            None => Vec::new(),
        };
        let has_consumers = !consumers.is_empty();
        match self.key.take() {
            Some(key) => {
                let probe = self.pk_probe.take();
                if has_consumers {
                    let affected = self
                        .delete_row_with_reference_check(&key, probe.as_ref(), &consumers)
                        .await?;
                    Ok(Some(ExecResult::AffectedRows(affected)))
                } else {
                    let affected = self.delete_row(&key, probe.as_ref()).await?;
                    Ok(Some(ExecResult::AffectedRows(affected)))
                }
            }
            None => {
                let entries = self.table_meta.index_manager.scan_all().await?;
                if has_consumers {
                    let affected = self
                        .delete_all_with_reference_check(entries, &consumers)
                        .await?;
                    Ok(Some(ExecResult::AffectedRows(affected)))
                } else if self.snapshot.is_some() {
                    let mut affected = 0u64;
                    for (key, rid) in entries {
                        let lookup = self.lookup_candidate(rid).await?;
                        let Some((resolved_rid, _)) = self.resolve_candidate(lookup).await? else {
                            continue;
                        };
                        affected += self.delete_row_at(Some(&key), Some(resolved_rid)).await?;
                    }
                    Ok(Some(ExecResult::AffectedRows(affected)))
                } else {
                    let mut affected = 0u64;
                    for (key, rid) in entries {
                        affected += self.delete_row_at(Some(&key), Some(rid)).await?;
                    }
                    Ok(Some(ExecResult::AffectedRows(affected)))
                }
            }
        }
    }
}

impl DeleteExecutor {
    /// 全宽列声明类型序（探测核验读回行值的反序列化输入；仅探测臂消费）。
    fn schema(&self) -> Vec<ColumnType> {
        self.table_meta
            .columns
            .iter()
            .map(|(_, ct)| ct.clone())
            .collect()
    }

    /// 单行形态 + FK 消费者在场（T6）：定位 → 读行值 → 检查段（RESTRICT
    /// 拒绝零副作用）→ 既有 `delete_row_at` 删除序 → 处置段（级联波次 /
    /// SET NULL）。未命中零副作用早退（无引用可谈）。
    async fn delete_row_with_reference_check(
        &mut self,
        key: &[u8],
        probe: Option<&Value>,
        consumers: &[(Arc<crate::storage::data::TableMeta>, crate::storage::data::ForeignKeyMeta)],
    ) -> Result<u64> {
        let Some(row_id) = self.locate_row(key, probe).await? else {
            return Ok(0);
        };
        let schema = self.schema();
        let Some(values) = super::insert::read_visible_row_values(
            &self.buffer_pool,
            row_id,
            &schema,
            &self.table_meta.defaults,
        )
        .await?
        else {
            // 不可读槽（墓碑容忍面）：既有删除序照常，无引用行值可检查
            //（值已不存在——消费者不可能引用不存在的值）。
            return self.delete_row_at(Some(key), Some(row_id)).await;
        };
        let references = super::foreign_key::check_parent_mutation(
            &self.table_meta,
            consumers,
            super::foreign_key::ParentMutationKind::Delete,
            &self.buffer_pool,
            &self.tx_manager,
            std::slice::from_ref(&values),
            None,
        )
        .await?;
        let affected = self.delete_row_at(Some(key), Some(row_id)).await?;
        let mut processed = std::collections::HashSet::from([(
            self.table_meta.name.clone(),
            row_id,
        )]);
        if let Some(tm) = self.table_manager.as_ref() {
            super::foreign_key::dispose_parent_mutation(
                tm,
                &self.buffer_pool,
                &self.tx_manager,
                self.wal_buffer.as_ref(),
                self.tx_id,
                super::foreign_key::ParentMutationKind::Delete,
                references,
                &mut processed,
            )
            .await?;
        }
        Ok(affected)
    }

    /// 全表形态 + FK 消费者在场（T6）：全部条目行值先物化（检查段先于本
    /// 语句任何写——批量违反零副作用），既有删除循环照常，处置段其后推进。
    /// 不可读槽从受影响集合剔除（值已不存在）但照常删除（既有行为）。
    async fn delete_all_with_reference_check(
        &mut self,
        entries: Vec<(Vec<u8>, RowId)>,
        consumers: &[(Arc<crate::storage::data::TableMeta>, crate::storage::data::ForeignKeyMeta)],
    ) -> Result<u64> {
        let schema = self.schema();
        let mut affected_rows: Vec<Vec<Value>> = Vec::new();
        let mut deleted: Vec<(Vec<u8>, RowId)> = Vec::new();
        let mut processed: std::collections::HashSet<(String, RowId)> =
            std::collections::HashSet::new();
        for (key, rid) in entries {
            if self.snapshot.is_some() {
                let lookup = self.lookup_candidate(rid).await?;
                let Some((resolved_rid, values)) = self.resolve_candidate(lookup).await? else {
                    continue;
                };
                deleted.push((key, resolved_rid));
                processed.insert((self.table_meta.name.clone(), resolved_rid));
                affected_rows.push(values);
            } else {
                deleted.push((key, rid));
                processed.insert((self.table_meta.name.clone(), rid));
                if let Some(values) = super::insert::read_visible_row_values(
                    &self.buffer_pool,
                    rid,
                    &schema,
                    &self.table_meta.defaults,
                )
                .await?
                {
                    affected_rows.push(values);
                }
            }
        }
        let references = super::foreign_key::check_parent_mutation(
            &self.table_meta,
            consumers,
            super::foreign_key::ParentMutationKind::Delete,
            &self.buffer_pool,
            &self.tx_manager,
            &affected_rows,
            None,
        )
        .await?;
        let mut affected_count = 0u64;
        for (key, rid) in deleted {
            affected_count += self.delete_row_at(Some(&key), Some(rid)).await?;
        }
        if let Some(tm) = self.table_manager.as_ref() {
            super::foreign_key::dispose_parent_mutation(
                tm,
                &self.buffer_pool,
                &self.tx_manager,
                self.wal_buffer.as_ref(),
                self.tx_id,
                super::foreign_key::ParentMutationKind::Delete,
                references,
                &mut processed,
            )
            .await?;
        }
        Ok(affected_count)
    }

    /// 单行定位（MS66 T15）：探测值在位——`search_all` 全候选 + 回表按键位
    /// 值核验（`pk_value_matches`），只接受值匹配行，无匹配维持未命中零副
    /// 作用（affected 0）；探测值缺席——既有 `search` 首候选定位逐字节
    /// （直呼构造行为不变）。
    async fn locate_row(&self, key: &[u8], probe: Option<&Value>) -> Result<Option<RowId>> {
        match probe {
            Some(probe) => {
                let schema = self.schema();
                let mut located = None;
                for row_id in self.table_meta.index_manager.search_all(key).await? {
                    let lookup = self.lookup_candidate(row_id).await?;
                    let values = match &lookup {
                        super::insert::RowLookup::Visible { values, .. } => values.clone(),
                        super::insert::RowLookup::Absent => continue,
                        super::insert::RowLookup::Stale {
                            visible_row_id, ..
                        } => {
                            match super::insert::read_visible_row_values(
                                &self.buffer_pool,
                                *visible_row_id,
                                &schema,
                                &self.table_meta.defaults,
                            )
                            .await?
                            {
                                Some(values) => values,
                                None => continue,
                            }
                        }
                    };
                    let Some(stored) = values.get(self.table_meta.pk_index) else {
                        continue;
                    };
                    if !super::insert::pk_value_matches(stored, probe) {
                        continue;
                    }
                    if let Some((resolved, _)) = self.resolve_candidate(lookup).await? {
                        located = Some(resolved);
                    }
                    break;
                }
                Ok(located)
            }
            None => {
                let Some(id) = self.table_meta.index_manager.search(key).await? else {
                    return Ok(None);
                };
                if self.snapshot.is_none() {
                    Ok(Some(id))
                } else {
                    let lookup = self.lookup_candidate(id).await?;
                    Ok(self
                        .resolve_candidate(lookup)
                        .await?
                        .map(|(resolved, _)| resolved))
                }
            }
        }
    }

    async fn lookup_candidate(&self, rid: RowId) -> Result<super::insert::RowLookup> {
        let schema = self.schema();
        super::insert::lookup_row_for_write(
            &self.buffer_pool,
            rid,
            &schema,
            &self.table_meta.defaults,
            self.snapshot.as_ref(),
        )
        .await
    }

    async fn resolve_candidate(
        &self,
        lookup: super::insert::RowLookup,
    ) -> Result<Option<(RowId, Vec<Value>)>> {
        let schema = self.schema();
        super::insert::resolve_row_lookup(
            lookup,
            self.snapshot.as_ref(),
            &self.buffer_pool,
            &self.tx_manager,
            self.tx_id,
            &schema,
            &self.table_meta.defaults,
        )
        .await
    }

    /// 单行定位 + 删除（MS66 T15）：探测值在位时定位核验只删值匹配行；
    /// 既有首候选定位逐字节（直呼构造行为不变）。
    async fn delete_row(&mut self, key: &[u8], probe: Option<&Value>) -> Result<u64> {
        let row_id = self.locate_row(key, probe).await?;
        self.delete_row_at(Some(key), row_id).await
    }

    /// 既有单行删除路径逐字节承载（T6 提取共享——禁止复制墓碑/索引清理序）：
    /// 未命中零副作用早退、墓碑写、版本登记、链指针补写、PK/唯一/二级条目
    /// 清理、WAL。返回实际删除行数（命中 1 / 未命中 0）。MS66（T15）：全表
    /// 形态按枚举条目自身 rid 直接进入本路径，每行恰一次。
    ///
    /// MS65 Iter001（T6）：`key` 泛化为 `Option`（FK 级联删除通道）——无键
    /// 行（NULL/非 INT 隐式首列主键，无 PK 索引条目）按 rid 直接删除，PK
    /// 条目清理自然跳过（无条目可清）；唯一/二级条目清理仍按行值派生执行
    ///（`unique_keys_of_row` 同一提取趟）。键控行 `Some(key)` 逐字节既有
    /// 行为。`pub(crate)` 供 FK 处置单元（`foreign_key::delete_child_row`）
    /// 复用同一删除序——不复制第二套墓碑/索引清理序。
    pub(crate) async fn delete_row_at(
        &mut self,
        key: Option<&[u8]>,
        row_id: Option<RowId>,
    ) -> Result<u64> {
        // 未命中键零副作用早退（MS21 Iter001 D16）：定位未命中时返回
        // affected 0，不触碰墓碑/唯一/PK 条目/WAL。此前无条件
        // `index_manager.delete` 会以「首个 ≥」插入位误删邻近条目；键大于
        // 全部键时上抛 KeyNotFound 误报。命中路径逐字节不变。
        if row_id.is_none() {
            return Ok(0);
        }

        // MS23 Iteration 001 (2.7/D7): 唯一列键值提取——写墓碑前从 rid 处
        // slot 数据反序列化行元组（SlotNotFound 容忍路径无元组可读，与 PK
        // 同型跳过唯一删除）。MS21 Iter002 (T2-d/D7)：同趟兼提二级列键。
        let (unique_keys, secondary_keys) = match row_id.as_ref() {
            Some(rid) => self.unique_keys_of_row(*rid).await?,
            None => (Vec::new(), Vec::new()),
        };

        // MS09 Iter000 (D1, I033): express the delete as an independent
        // tombstone version slot (create_tx = deleter, commit = delete
        // sentinel, chain pointer -> deleted row). The deleted version's own
        // header is no longer overwritten: while the deleter is uncommitted,
        // snapshot-less scans fall through to the pre-delete version, and the
        // tombstone stays self-describing for the deleter-commit-state
        // suppression decision. The header read doubles as the existence
        // probe for the pre-existing SlotNotFound tolerance (test fixtures).
        //
        // change 2026-10-24-open-defect-batch-storage-ddl-legacy-evidence
        // Iteration 005 (ISS24, DML 同形面)：写序与 DDL 改写路径
        // （`src/storage/data/table_manager.rs` 的 `alter_drop_column` DELETE
        // 腿）**同形**——不带链指针写 → 登记 → 补链指针 → 再清理索引条目。
        // 放弃（语句 future 被丢弃）可能落在「写出版本槽」与「登记版本」之间：
        // 带链指针的墓碑按删除者的事务状态压制其前驱版本，而回收的覆盖面由
        // 登记的时点决定 ⇒ 看不到未登记的墓碑 ⇒ 被放弃的 `DELETE` 隐藏了它
        // 已删除的那一行。不带链指针的墓碑不压制任何前驱版本 ⇒ 该窗口无害。
        // 槽的终态内容（create_tx / 删除哨兵 / 链指针）与修复前逐字节相同。
        let mut tombstone_rid: Option<RowId> = None;
        if let Some(rid) = &row_id {
            match self.buffer_pool.read_version_header(*rid).await {
                Ok(_) => {
                    let tombstone = VersionHeader::new(self.tx_id, None).mark_deleted();
                    let written = write_tuple_to_data_page(
                        &self.buffer_pool,
                        &self.table_meta,
                        &tombstone,
                        &[],
                    )
                    .await?;
                    self.buffer_pool
                        .clear_all_visible(PageId(written.page_id as u64));
                    self.buffer_pool
                        .clear_all_visible(PageId(rid.page_id as u64));
                    tombstone_rid = Some(written);
                }
                Err(StorageError::SlotNotFound(_)) => {
                    // Data page/slot doesn't exist — skip the tombstone write.
                    // The index entry will still be removed, which is sufficient
                    // for PK lookup correctness.
                }
                Err(e) => return Err(e),
            }
        }

        // 登记在链指针之前——登记之后回收才看得见这个版本（放弃窗口内的墓碑
        // 必须能被中和）。登记对象与既有形态逐字节相同：写了墓碑就登记墓碑槽，
        // 否则登记被删行的 rid（slot-missing 容忍臂的既有形状）。
        if let Some(rid) = row_id {
            let recorded = tombstone_rid.unwrap_or(rid);
            self.tx_manager
                .record_version(self.tx_id, &self.table_meta.name, recorded)
                .await;
        }

        // 补链指针：墓碑指向被删的旧行（终态与修复前逐字节相同）。
        if let (Some(tombstone), Some(rid)) = (tombstone_rid, row_id) {
            update_version_header_in_data_page(
                &self.buffer_pool,
                tombstone,
                VersionHeader::new(self.tx_id, None)
                    .with_next_version(rid)
                    .mark_deleted(),
                &[],
            )
            .await?;
        }

        // 索引条目清理在链指针之后——放弃窗口落在链指针之前时，条目仍在位。
        // MS66（D7）：改用 delete_exact(key, rid) 只删本行条目——哈希派生键
        // 下同键可有多行（碰撞），歧义 `delete` 原语可能误删同键他行条目。
        // INT 主键键值一一对应，删除的条目与修复前逐字节相同。
        // MS66 rework（D12）：PK 通道走重平衡变体，欠载叶恢复既有合并释放。
        // MS65 Iter001（T6）：key 泛化 Option——无键行（FK 级联通道按 rid
        // 删除）无 PK 条目可清，自然跳过；键控行逐字节既有行为。
        if let (Some(rid), Some(key)) = (row_id, key) {
            self.table_meta
                .index_manager
                .delete_exact_rebalancing(key, rid)
                .await?;
        }

        // MS23 Iteration 001 (2.7/D7): 删 PK 条目同区逐唯一列移除条目——
        // 不移除则残留条目使后续同值插入假阳性 DuplicateKey。
        for (uindex, key) in &unique_keys {
            uindex.delete(key).await?;
        }

        // MS21 Iter002 (T2-d/D7)：逐二级索引以 `delete_exact` 清理被删行的
        // 条目（按 tuple 派生键精确定位；重复键并存下其余条目不受扰）。
        for (sindex, key) in &secondary_keys {
            if let Some(rid) = row_id {
                sindex.delete_exact(key, rid).await?;
            }
        }

        // M10: record the version object for commit/abort bookkeeping — the
        // tombstone slot when one was written, the deleted row's rid
        // otherwise (slot-missing tolerance keeps its pre-change shape).
        // commit() keeps the tombstone sentinel (version_chain commit guard);
        // abort neutralizes the tombstone slot (manager abort cleanup).
        //
        // WAL: Delete record carrying the deleted row's rid (record
        // format and field semantics unchanged; recovery rebuilds the
        // tombstone slot from it). BeginTxn/CommitTxn are written by
        // TransactionManager::begin()/commit() (the single source of
        // truth).
        if let Some(rid) = row_id {
            if let Some(wal) = &self.wal_buffer {
                wal.append(WalRecord::Delete {
                    tx_id: self.tx_id,
                    table_name: self.table_meta.name.clone(),
                    row_id: rid,
                })
                .await;
            }
        }

        Ok(1)
    }
}
