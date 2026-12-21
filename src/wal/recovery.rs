//! 恢复管理器
//!
//! 负责启动时重放 WAL，恢复未完成事务

use super::{GroupVerdict, WalError, WalReader, WalRecord};
use crate::executor::Value;
use crate::storage::btree::CatalogRootSlot;
use crate::storage::data::{SecondaryIndexMeta, TableMeta, UniqueIndexMeta};
use crate::storage::page_format::{
    deserialize_row, overflow, ColumnType, RowId, SlottedPage, SlottedPageRef, MAX_PAGE_SLOTS,
};
use crate::storage::{
    corrupted_data_page_slot_count_error, corrupted_data_page_slot_error,
    update_version_header_in_data_page, write_tuple_to_data_page, BufferPool, CatalogKind,
    IndexManager, PageId, StorageError, TableManager,
};
use crate::transaction::VersionHeader;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

/// 恢复结果
#[derive(Debug, Default)]
pub struct RecoveryResult {
    pub committed_tx_ids: HashSet<u64>,
    pub aborted_tx_ids: HashSet<u64>,
    pub uncommitted_tx_ids: HashSet<u64>,
    pub redo_count: usize,
    /// MS17-T02 Iter002（design D8）：位点携带的事务分配器水位（LSN 捕获后
    /// 读取；16B 旧格式位点/无位点为 `None`）。`Database::open` 以
    /// max(WAL 观测最大 id, 本水位) 推进分配器，checkpoint 截断 WAL 后
    /// 高水位前提仍然健全。
    pub checkpoint_tx_watermark: Option<u64>,
    /// T2（change 2026-10-04-external-review-gaps D2）：打开时 WAL 是否曾含
    /// 事务记录（任一非 Checkpoint 记录，无论恢复重放是否实际发生 redo）。
    /// 恢复会话 WAL 收敛的判定标志——`CheckpointManager` 零工作守卫把该
    /// 形态视同未决工作（marker-only 空事务形态三集合为空但 WAL 仍有
    /// Begin/Commit 记录，故按记录类别判定而非集合）。
    pub wal_had_tx_records: bool,
}

/// R-T0b-R7 (D10) + T8-R2：重放期的磁盘版本多映射，按表分桶。
///
/// - `keyed`：table → PK key → 升序 row ids（键位可键控的版本，键 =
///   `Value::to_key` 字节）。
/// - `keyless`：table → tuple 原始字节 → 升序 row ids（键位不可键控的
///   版本——T8-R1 起落库不入索引的行；桶键即 tuple 字节，Update 推导按
///   old_tuple 字节取候选集）。
///
/// Update 臂 `old_row_id` 推导读取对应桶；判重与索引维护由重放后的重建
/// 统一负责（R-T0b-R8）。
#[derive(Default)]
struct PkVersionMaps {
    keyed: HashMap<String, HashMap<Vec<u8>, Vec<RowId>>>,
    keyless: HashMap<String, HashMap<Vec<u8>, Vec<RowId>>>,
}

/// 恢复上下文：跨 `redo_record` 调用追踪每张表的链/tail 状态。
///
/// T0b 设计：原 `redo_record` 三臂都走 `write_tuple_to_data_page` 追加到
/// 当前 tail，丢失了 WAL 记录的 (page_id, slot_id)，导致恢复后 B-Tree 指
/// 针与数据页分叉。位置寻址重放修复后，需要在跨调用的状态中追踪每张表
/// 已写入的「上一页」——当当前重放记录的目标页与之不同（页间切换，即
/// 运行期 `write_tuple_to_data_page` 的溢出新页序）时，把 prev.next 置
/// 为 current 重建链，并把内存 `data_page_tail` 跟着挪到最后一页。
struct RedoContext {
    /// table_name → 该表在本次重放中最近一次写入的目标页。
    /// 重放开始时为空；每条 Insert/Update 完成后更新。
    table_last_page: HashMap<String, PageId>,
    /// R-T0b-R7 (D10)：`Some` 表示本次打开有已提交 data 记录重放
    /// （redo_count > 0），三臂全部 B-Tree 自由，Update 经多映射派生
    /// `old_row_id`，PK 索引由重放后的重建统一负责（R-T0b-R8）；
    /// `None` 保持既有 redo_count == 0 路径（消费磁盘树）逐字节不变。
    pk_versions: Option<PkVersionMaps>,
}

impl RedoContext {
    fn new() -> Self {
        Self {
            table_last_page: HashMap::new(),
            pk_versions: None,
        }
    }

    fn is_deindexed(&self) -> bool {
        self.pk_versions.is_some()
    }
}

/// 向升序候选集中插入一个 rid（按 (page_id, slot_id) 排序）。
fn insert_row_id_sorted(candidates: &mut Vec<RowId>, rid: RowId) {
    let pos = candidates.partition_point(|r| (r.page_id, r.slot_id) < (rid.page_id, rid.slot_id));
    candidates.insert(pos, rid);
}

/// 页扫描闭包产出：`data_page.rs` 页遍历共用形态（build_pk_version_maps）。
/// MS27 T5：闭包内只做 header 解析与 locator 判定，tuple 段以
/// `overflow::TupleRef` 带出（内联为持有副本，溢出为 locator 字段），键
/// 派生在闭包外装配后进行。
type PreScanPage = crate::storage::Result<(u32, Vec<(overflow::TupleRef, RowId)>)>;
/// 页扫描闭包产出（rebuild_pk_indexes）：(rid, header, tuple 段引用)。
/// MS27 T5：闭包内只做 header 解析与 locator 判定；PK/唯一/二级键在闭包外
/// 装配 tuple 后经 `extract_index_keys` 派生（唯一列键向量与该表 qualifying
/// UNIQUE 列序号表逐位对齐 MS23 Iter001；二级列键向量与 catalog 登记段逐位
/// 对齐 MS21 Iter002）。
type RebuildScanPage =
    crate::storage::Result<(u32, Vec<(RowId, VersionHeader, overflow::TupleRef)>)>;
/// 重建扫描 slot 表：rid → (header, PK 键, PK 完整值, 唯一条目 (键, 键列值),
/// 二级列键)。MS66（D8/T5）：PK 完整值供跨链主键判重按 `Value::equals` 比对
/// ——哈希派生键下键字节相同不等于值相同。MS66 Iter002（T9）：唯一条目键列
/// 完整值供跨链唯一判重按 `key_columns_match` 比对（同型理由）。
/// MS66 Iter002（T9）：跨链唯一判重桶——派生键字节 → 该键下的（键列完整值，
/// RowId）列表。碰撞值共享桶，桶内按完整值比对区分真重复与碰撞。
type UniqueDuplicateBuckets = Vec<HashMap<Vec<u8>, Vec<(Vec<Value>, RowId)>>>;

type RebuildSlots = HashMap<
    RowId,
    (
        VersionHeader,
        Option<Vec<u8>>,
        Option<Value>,
        Vec<Option<(Vec<u8>, Vec<Value>)>>,
        Vec<Option<Vec<u8>>>,
    ),
>;

/// 预扫描 slot 键（T8-R2）：`Keyed` = PK 键字节；`Keyless` = tuple 原始字节。
enum PrescanSlotKey {
    Keyed(Vec<u8>),
    Keyless(Vec<u8>),
}

/// change 2026-10-25-ms37-defect-ledger-closure Iteration 005（T5）：恢复面
/// **扫描类**读点上的损坏槽**跳过记录**。
///
/// 两种损坏形态并列：
/// - **页级形态**：页头声称的槽数超出该页的槽目录容量 ⇒ 该页的槽目录整体
///   不可定位（`get_slot` 的定位算术整数下溢）⇒ 扫描类跳过**整页**；
/// - **槽级形态**：单个槽的负载越界 ⇒ 扫描类跳过**该槽**。
///
/// 跳过**必须被报出**（不得静默）——计数为**局部**计数（每个扫描点各自
/// 维护），**不新增** `RecoveryResult` 的公共字段、不新增命令参数 / 配置项。
#[derive(Debug, Clone, Copy)]
enum RecoverySkip {
    /// 页级形态：整页跳过（点名该页与页头声称的槽数）。
    Page { page_id: u64, slot_count: usize },
    /// 槽级形态：该槽跳过（点名该页与该槽序号）。
    Slot {
        page_id: u64,
        slot_index: usize,
        offset: usize,
        length: usize,
    },
}

/// 扫描点的**局部跳过计数**（每个扫描点各自维护——不进公共 API 面）。
#[derive(Debug, Default, Clone, Copy)]
struct RecoverySkipCount {
    /// 整页跳过的页数（页级形态）。
    pages: usize,
    /// 单槽跳过的槽数（槽级形态）。
    slots: usize,
}

impl RecoverySkipCount {
    /// 由跳过记录汇总出局部计数。
    fn of(skips: &[RecoverySkip]) -> Self {
        let mut count = Self::default();
        for skip in skips {
            match skip {
                RecoverySkip::Page { .. } => count.pages += 1,
                RecoverySkip::Slot { .. } => count.slots += 1,
            }
        }
        count
    }
}

/// 恢复告警的**报出**——沿用本文件既有的 `eprintln!` 形态（stderr）。
///
/// 报出内容点名**该页**（页级形态）与**该页的槽序号**（槽级形态）⇒ 跳过
/// 不得静默。先一行局部计数汇总，再逐条细节。
fn report_recovery_skips(context: &str, count: &RecoverySkipCount, skips: &[RecoverySkip]) {
    if count.pages == 0 && count.slots == 0 {
        return;
    }
    let mut parts: Vec<String> = Vec::new();
    if count.pages > 0 {
        parts.push(format!("{} damaged page(s)", count.pages));
    }
    if count.slots > 0 {
        parts.push(format!("{} damaged slot(s)", count.slots));
    }
    eprintln!("[recovery] {}: skipped {}", context, parts.join(", "));
    for skip in skips {
        match skip {
            RecoverySkip::Page {
                page_id,
                slot_count,
            } => eprintln!(
                "[recovery] {}: skipped page {} (its header claims {} slots, \
                 the slot directory capacity is {})",
                context, page_id, slot_count, MAX_PAGE_SLOTS
            ),
            RecoverySkip::Slot {
                page_id,
                slot_index,
                offset,
                length,
            } => eprintln!(
                "[recovery] {}: skipped slot {} of page {} (its payload range [{}, {}) \
                 lies outside the page data area)",
                context,
                slot_index,
                page_id,
                offset,
                offset + length
            ),
        }
    }
}

/// 位置寻址写入 helper：把 (vh + tuple_bytes) 落到 WAL 记录的 (page, slot)。
///
/// 行为：
///   1. `get_page(row_id.page_id)`：若文件长度未到（首次恢复时）则隐式延展
///      ——由后续 `get_page` 的实现保证；不再显式 `allocate_page`。
///   2. 页类型字节 0 则 init(0x03) 数据页。
///   3. `get_slot_by_logical_id(row_id.slot_id)` 若 Some → 已存在，
///      幂等跳据（crash-during-recovery re-entry）。
///   4. 按 WAL 记录的 logical_id 强制落位（`add_slot_with_logical_id`，
///      Iteration 002 T8/R10 收敛；幂等命中已在 3 跳过）。显式报错收窄为
///      物理落位失败（页满 / IO；K05 语义保持——不再假设重放分配序列 ==
///      运行期分配序列）。
///   5. 页链更新：若 ctx 中上次目标页 != 当前目标页，置 prev.next = current。
///   6. 内存 `data_page_tail` 跟随到当前目标页。
///   7. M21 镜像：`clear_all_visible` + `update_visibility_on_insert`。
///
/// MS27 T5（三段式，溢出感知）：超页 slot_data 无法内联落位，重排为
/// ① 页读闭包（init + 幂等检查）→ ② 闭包外溢出链写（>4074 才走，链先于
/// locator——失败自清理，无 dangling locator）→ ③ 落位闭包（31B locator
/// slot 或内联 slot_data 强制落位）。幂等命中在链写之前判定：重复恢复不
/// 重复分配链页。链写/落位失败均 `RedoFailed`（K05 物理落位失败类）；
/// 落位失败时本次已写链页 best-effort 释放（对齐运行期写路径 T3 语义）。
async fn redo_tuple_at_row_id(
    buffer_pool: &Arc<BufferPool>,
    table_meta: &Arc<TableMeta>,
    row_id: RowId,
    version_header: &VersionHeader,
    tuple_bytes: &[u8],
    ctx: &mut RedoContext,
) -> Result<(), WalError> {
    let page_id = PageId(row_id.page_id as u64);
    let table_name = table_meta.name.clone();

    // ① 读闭包：未初始化页 init 为数据页 + 幂等检查（不在此落位——超页
    //    行的链写必须在页锁闭包之外进行）。
    let already_present: bool = {
        let guard = buffer_pool.get_page(page_id).await.map_err(|e| {
            WalError::RedoFailed(format!("get_page for row_id {:?} failed: {}", row_id, e))
        })?;
        // MS37 T5（T5）：**页级判据前置**——`get_slot_by_logical_id` 按页头
        // 声称的槽数迭代槽目录；槽数超出槽目录容量时定位算术整数下溢 ⇒ 越界
        // 切片 panic ⇒ 进程 abort。本点属**已提交记录重放类** ⇒ **不跳过该
        // 记录** ⇒ 以明确的错误结束恢复与打开（复用 `CorruptedDataPage`，
        // 不新增错误变体）。
        let probe: crate::storage::Result<bool> = guard.modify_page(|page| {
            if page.data[0] == 0 {
                let _ = SlottedPage::init(page, 0x03);
            }
            let slotted = SlottedPage::new(page);
            if slotted.slot_count_exceeds_capacity() {
                return Err(corrupted_data_page_slot_count_error(
                    page_id.0,
                    slotted.slot_count(),
                ));
            }
            Ok(slotted.get_slot_by_logical_id(row_id.slot_id).is_some())
        });
        probe.map_err(|e| {
            WalError::RedoFailed(format!(
                "redo_tuple_at_row_id for row_id {:?} idempotency probe failed: {}",
                row_id, e
            ))
        })?
    };

    // ② 闭包外拼装落位数据：内联 slot_data，或溢出链 + 31B locator slot。
    //    幂等命中短路在链写之前（重复恢复不重复分配链页）。
    let mut overflow_first_page: Option<u32> = None;
    let slot_data: Vec<u8> = if already_present {
        Vec::new()
    } else if VersionHeader::SIZE + tuple_bytes.len() > overflow::INLINE_SLOT_MAX {
        let first = overflow::write_overflow_chain(buffer_pool, tuple_bytes)
            .await
            .map_err(|e| {
                WalError::RedoFailed(format!(
                    "redo_tuple_at_row_id for row_id {:?} overflow chain write failed: {}",
                    row_id, e
                ))
            })?;
        let mut locator_slot = version_header.to_bytes();
        locator_slot.extend_from_slice(&overflow::encode_locator(tuple_bytes.len() as u32, first));
        overflow_first_page = Some(first);
        locator_slot
    } else {
        let mut sd = version_header.to_bytes();
        sd.extend_from_slice(tuple_bytes);
        sd
    };

    // ③ 落位闭包：按 WAL 记录的 logical_id 强制收敛（Iteration 002 T8/R10）。
    //    运行期页内 logical_id 单调分配且永不回收 → (page, logical_id)
    //    唯一对应一个版本；重放按记录 id 落位即收敛，不再依赖「重放分配
    //    序列 == 运行期分配序列」假设——中止事务的数据记录不重放（redo
    //    只重放已提交事务）而其运行期 id 已消耗、后续已提交记录引用更大
    //    id 的形态（abort → 重插）即此前 dense 校验的失配源。
    if !already_present {
        let guard = buffer_pool.get_page(page_id).await.map_err(|e| {
            WalError::RedoFailed(format!("get_page for row_id {:?} failed: {}", row_id, e))
        })?;
        let write_result: std::result::Result<(), String> = guard.modify_page(|page| {
            let mut slotted = SlottedPage::new(page);
            slotted
                .add_slot_with_logical_id(&slot_data, row_id.slot_id)
                .map(|_| ())
                .map_err(|e| format!("add_slot failed: {}", e))
        });
        if let Err(e) = write_result {
            // locator 未落位——本次已写链页 best-effort 释放（无 dangling）。
            if let Some(first) = overflow_first_page {
                let _ = overflow::free_overflow_chain(buffer_pool, first, &[]).await;
            }
            return Err(WalError::RedoFailed(format!(
                "redo_tuple_at_row_id for row_id {:?} failed: {}",
                row_id, e
            )));
        }
    }

    // 3. 链更新：跨页时把 prev.next 置为 current
    if let Some(&prev) = ctx.table_last_page.get(&table_name) {
        if prev != page_id {
            let prev_guard = buffer_pool.get_page(prev).await.map_err(|e| {
                WalError::RedoFailed(format!(
                    "chain-link get_page(prev={:?}) failed: {}",
                    prev, e
                ))
            })?;
            prev_guard.modify_page(|page| {
                let next_u32 = page_id.0 as u32;
                page.data[5..9].copy_from_slice(&next_u32.to_le_bytes());
            });
        }
    }
    ctx.table_last_page.insert(table_name.clone(), page_id);

    // 4. 内存 data_page_tail 跟随
    *table_meta.data_page_tail.lock().unwrap() = page_id;

    // 5. M21 镜像：clear + insert hint
    buffer_pool.clear_all_visible(page_id);
    buffer_pool.update_visibility_on_insert(page_id, version_header.create_tx_id());

    Ok(())
}

/// 从已序列化的 tuple bytes 提取 PK 的 B-Tree 键。
///
/// 复用 executor 的 `deserialize_row`，按 `TableMeta.pk_index` 选列后经
/// [`extract_pk_key_for_value`] 派生。None 表示该行无键（NULL 键位、隐式
/// 通道非 Int 值、显式主键不可派生值如 NaN）——T8-R2 起无键版本按 tuple
/// 原始字节入 keyless 桶追踪（重放路径）。
///
/// MS66（D8/T5）：显式主键按统一派生入口派生（非 INT 主键为哈希派生键），
/// 恢复链与运行期同源——显式非 INT 主键行 redo 不再落 keyless 桶、不再对
/// 可派生类型报 `PK extraction failed`；隐式首列主键通道保持 `to_key` 语义
/// （判据同运行期 `derive_pk_key_legacy`，A1/S17）。
fn extract_pk_key(table_meta: &Arc<TableMeta>, tuple_data: &[u8]) -> Option<Vec<u8>> {
    let schema: Vec<_> = table_meta
        .columns
        .iter()
        .map(|(_, ct)| ct.clone())
        .collect();
    // MS21 Iter003 (T3-a/D9): width-aware + DEFAULT overlay——与运行期
    // 读回同源（PK 列恒在存活前缀，overlay 对 PK 派生无行为差异）。
    let values = deserialize_row(tuple_data, &schema, &table_meta.defaults).ok()?;
    let pk_value = values.get(table_meta.pk_index)?;
    extract_pk_key_for_value(table_meta, pk_value)
}

/// MS66（D8/T5）：主键键派生的显式性分支——显式主键（`TableMeta
/// .explicit_primary_key`）按统一派生入口按声明类型派生；隐式首列主键通道
/// 保持 `to_key`。与运行期 `executor::insert::derive_pk_key_legacy` 同判据
/// 同入口，键派生单一来源（Invariants）。
fn extract_pk_key_for_value(table_meta: &TableMeta, pk_value: &Value) -> Option<Vec<u8>> {
    let key = if table_meta.explicit_primary_key {
        let column = &table_meta.columns[table_meta.pk_index].1;
        Value::derive_index_key(std::slice::from_ref(column), std::slice::from_ref(pk_value))
    } else {
        pk_value.to_key()
    }?;
    Some(key.as_bytes().to_vec())
}

/// MS23 Iter001 (2.8/D9) + MS66 Iter002（D4）：一次 tuple 反序列化同时提取
/// PK 键与各唯一条目键（键列清单由 `unique_specs` 逐条目给定，与登记序同
/// 序）。反序列化失败或任一键分量不可派生（NULL / NaN）→ 对应位 None——
/// NULL 不入唯一索引，同运行期语义（A2）。
///
/// MS24 Iter001 replan (2.9/D9)：`pub(crate)` 供事务层回滚通道复用为墓碑
/// 行的索引键派生单一来源（键派生规则零变化，仅可见性）。
///
/// 二级键与 `table_meta.secondary_indexes` 逐位对齐。每个位置用该索引记录的
/// 世代和完整列序。主键按显式性分支经统一派生入口派生（MS66 D8/T5）；唯一
/// 条目按键列清单经统一派生入口派生（MS66 Iter002 T9——INT 单列与 `to_key`
/// 逐字节一致，既有字节面不变）。
///
/// 提取结果：`(PK 键, 唯一条目键向量, 二级列键向量)`。唯一条目与传入键列
/// 清单表逐位对齐，二级列与表上的二级索引逐位对齐，不可派生位为 `None`。
pub(crate) type ExtractedIndexKeys = (Option<Vec<u8>>, Vec<Option<Vec<u8>>>, Vec<Option<Vec<u8>>>);

pub(crate) fn extract_index_keys(
    table_meta: &Arc<TableMeta>,
    unique_specs: &[Vec<usize>],
    tuple_data: &[u8],
) -> ExtractedIndexKeys {
    match extract_index_keys_with_pk_value(table_meta, unique_specs, tuple_data) {
        Some((pk, _pk_value, uniques, secondaries)) => {
            let unique_keys = uniques
                .into_iter()
                .map(|entry| entry.map(|(key, _values)| key))
                .collect();
            (pk, unique_keys, secondaries)
        }
        None => (
            None,
            vec![None; unique_specs.len()],
            vec![None; table_meta.secondary_indexes.len()],
        ),
    }
}

/// MS66（D8/T5 + Iter002 T9）：重建派生结果——`(PK 键, PK 完整值, 唯一条目
/// (键字节, 键列值) 向量, 二级列键向量)`；PK 完整值与唯一键列值供跨链判重
/// 按值比对（哈希派生键下键字节相同不等于值相同，键字节判重会把碰撞值误判
/// 为跨链重复）。
pub(crate) type ExtractedIndexKeysWithPkValue = (
    Option<Vec<u8>>,
    Option<Value>,
    Vec<Option<(Vec<u8>, Vec<Value>)>>,
    Vec<Option<Vec<u8>>>,
);

/// MS66（D8/T5 + Iter002 T9）：重建专用派生形态——同一次反序列化兼提存活
/// 版本的 PK 完整值与各唯一条目的键列完整值，供 `rebuild_pk_indexes` 跨链
/// 判重按值比对。PK 键经 [`extract_pk_key_for_value`] 显式性分支派生；唯一
/// 条目按键列清单经统一派生入口派生（INT 单列与 `to_key` 逐字节一致）；二级
/// 列同既有派生。反序列化失败返回 `None`（调用方整组 None，容忍语义不变）。
pub(crate) fn extract_index_keys_with_pk_value(
    table_meta: &Arc<TableMeta>,
    unique_specs: &[Vec<usize>],
    tuple_data: &[u8],
) -> Option<ExtractedIndexKeysWithPkValue> {
    let schema: Vec<_> = table_meta
        .columns
        .iter()
        .map(|(_, ct)| ct.clone())
        .collect();
    // MS21 Iter003 (T3-a/D9): width-aware + DEFAULT overlay——ADD COLUMN
    // 后对尾列建索引时，窄行按声明 DEFAULT 派生键（与运行期扫描/回填
    // 同源，恢复两态一致）。
    let values = deserialize_row(tuple_data, &schema, &table_meta.defaults).ok()?;
    let pk = values.get(table_meta.pk_index);
    let pk_key = pk.and_then(|v| extract_pk_key_for_value(table_meta, v));
    let pk_value = pk.cloned();
    let uniques = unique_specs
        .iter()
        .map(|columns| {
            let types: Vec<ColumnType> = columns
                .iter()
                .map(|&i| table_meta.columns[i].1.clone())
                .collect();
            let key_values: Vec<Value> =
                columns.iter().map(|&i| values[i].clone()).collect();
            crate::executor::Value::derive_index_key(&types, &key_values)
                .map(|key| (key.as_bytes().to_vec(), key_values))
        })
        .collect();
    let secondaries = table_meta
        .secondary_indexes
        .iter()
        .map(|index| {
            index
                .derive_key(&schema, &values)
                .map(|key| key.as_bytes().to_vec())
        })
        .collect();
    Some((pk_key, pk_value, uniques, secondaries))
}

/// R-T0b-R7 (D10)：重放前对每张目录表扫描数据页链，构建磁盘版本多映射。
///
/// 页链遍历与 slot 遍历同 `build_superseded_map` 形态（buffer pool 读路径 +
/// `SlottedPageRef`）；每个 slot 按 tuple PK 归入对应键的候选集，rid 升序。
/// 槽形不完整（长度不足 / header 解析失败）的 slot 跳过。墓碑 slot 保留在
/// 映射中——它们仍是磁盘版本，max-rid 派生 + tuple 校验可正确越过。
async fn build_pk_version_maps(
    buffer_pool: &Arc<BufferPool>,
    table_manager: &Arc<TableManager>,
) -> Result<PkVersionMaps, WalError> {
    let mut maps = PkVersionMaps::default();
    let tables =
        table_manager.catalog().scan_tables().await.map_err(|e| {
            WalError::RedoFailed(format!("recovery pre-scan catalog failed: {}", e))
        })?;

    for row in tables {
        // MS21 Iter005 (T5-a/D12): view-definition rows have no TableMeta
        // and no data pages — nothing to pre-scan.
        if row.kind == CatalogKind::View {
            continue;
        }
        let table_name = row.table_name.clone();
        let meta = table_manager.get_table(&table_name).await.map_err(|e| {
            WalError::RedoFailed(format!(
                "recovery pre-scan: table '{}' lookup failed: {}",
                table_name, e
            ))
        })?;
        let keyed_map = maps.keyed.entry(table_name.clone()).or_default();
        let keyless_map = maps.keyless.entry(table_name).or_default();

        let mut page_id = Some(meta.data_page_head);
        while let Some(pid) = page_id {
            // MS37 T5（T5）：扫描类的**跳过记录**——跳过必须被报出（不得静默）。
            // 记录在页闭包内收集、闭包外报出（不在页锁内打印）。
            let mut skips: Vec<RecoverySkip> = Vec::new();
            let (next_page, entries) = buffer_pool
                .with_page_data(pid, |data| -> PreScanPage {
                    let slotted = SlottedPageRef::new(data);
                    let mut entries = Vec::new();
                    // MS37 T5（T5）：**页级判据前置**——页头声称的槽数超出该
                    // 页的槽目录容量时，取槽的定位算术整数下溢 ⇒ 越界切片
                    // panic ⇒ 进程 abort。扫描类跳过**整页**（页级形态的粒度
                    // 是页）并报出，其余页继续扫描。
                    if slotted.slot_count_exceeds_capacity() {
                        skips.push(RecoverySkip::Page {
                            page_id: pid.0,
                            slot_count: slotted.slot_count(),
                        });
                        return Ok((slotted.header().next_page_id, entries));
                    }
                    for index in 0..slotted.slot_count() {
                        let Some(slot) = slotted.get_slot(index) else {
                            continue;
                        };
                        // MS37 T5（T5）：**槽级有界读**——负载越界时跳过该槽
                        // 并报出（扫描类），其余槽继续入映射。
                        let Some(slot_data) = slotted.get_slot_data_checked(&slot) else {
                            skips.push(RecoverySkip::Slot {
                                page_id: pid.0,
                                slot_index: index,
                                offset: slot.offset as usize,
                                length: slot.length as usize,
                            });
                            continue;
                        };
                        if slot_data.len() < VersionHeader::SIZE {
                            continue;
                        }
                        if VersionHeader::from_bytes(&slot_data[..VersionHeader::SIZE]).is_none() {
                            continue;
                        }
                        // MS27 T5：locator 判定在闭包内，装配在闭包外
                        let tuple_ref =
                            overflow::TupleRef::from_slot_tuple(&slot_data[VersionHeader::SIZE..]);
                        entries.push((tuple_ref, RowId::new(pid.0 as u32, slot.logical_id)));
                    }
                    Ok((slotted.header().next_page_id, entries))
                })
                .await
                .map_err(|e| {
                    WalError::RedoFailed(format!(
                        "recovery pre-scan of table '{}' page {:?} failed: {}",
                        meta.name, pid, e
                    ))
                })?;

            // MS37 T5（T5）：扫描类的跳过**报出**（stderr）——不得静默。
            report_recovery_skips(
                &format!("pre-scan of table '{}'", meta.name),
                &RecoverySkipCount::of(&skips),
                &skips,
            );

            for (tuple_ref, rid) in entries {
                let slot_tuple = tuple_ref.resolve(buffer_pool).await.map_err(|e| {
                    WalError::RedoFailed(format!(
                        "recovery pre-scan of table '{}' row {:?} tuple assembly failed: {}",
                        meta.name, rid, e
                    ))
                })?;
                // T8-R2: 无键 slot 按 tuple 原始字节入 keyless 桶
                let slot_key = match extract_pk_key(&meta, &slot_tuple) {
                    Some(key) => PrescanSlotKey::Keyed(key),
                    None => PrescanSlotKey::Keyless(slot_tuple),
                };
                let bucket = match slot_key {
                    PrescanSlotKey::Keyed(key) => keyed_map.entry(key).or_default(),
                    PrescanSlotKey::Keyless(tuple) => keyless_map.entry(tuple).or_default(),
                };
                bucket.push(rid);
            }
            page_id = if next_page == 0 {
                None
            } else {
                Some(PageId(next_page as u64))
            };
        }

        for candidates in keyed_map.values_mut().chain(keyless_map.values_mut()) {
            candidates.sort_by_key(|rid| (rid.page_id, rid.slot_id));
        }
    }

    Ok(maps)
}

/// R-T0b-R7 (D10)：从多映射派生 Update 的 `old_row_id`。
///
/// 候选集升序，取 `< record.row_id` 的最大 rid（同键版本链 rid 序 ==
/// LSN 序：同行写者被行锁串行化，提交序即执行序，WAL 按提交序写）；
/// 派生槽的 tuple 必须与 WAL `old_tuple` 逐字节一致，否则显式报错（K05）。
async fn derive_old_row_id(
    buffer_pool: &Arc<BufferPool>,
    table_name: &str,
    candidates: &[RowId],
    record_row_id: RowId,
    old_tuple: &[u8],
) -> Result<RowId, WalError> {
    let pos = candidates.partition_point(|r| {
        (r.page_id, r.slot_id) < (record_row_id.page_id, record_row_id.slot_id)
    });
    if pos == 0 {
        return Err(WalError::RedoFailed(format!(
            "update redo: table '{}' old key has no version before row {:?} on disk",
            table_name, record_row_id
        )));
    }
    let old_row_id = candidates[pos - 1];

    // MS27 T5 两相：页闭包内只取 header 与 tuple 段分类（locator 字段或
    // 内联副本），溢出 payload 出闭包后装配，再与 WAL old_tuple 比较。
    let tuple_ref = buffer_pool
        .with_page_data(
            PageId(old_row_id.page_id as u64),
            |data| -> crate::storage::Result<overflow::TupleRef> {
                let slotted = SlottedPageRef::new(data);
                // MS37 T5（T5）：**页级判据前置**——页头声称的槽数超出该页
                // 的槽目录容量时，`get_slot_by_logical_id` 的槽目录定位整数
                // 下溢 ⇒ 越界切片 panic ⇒ 进程 abort。本点属**已提交记录重
                // 放类** ⇒ **不跳过该记录** ⇒ 以明确的错误结束恢复与打开
                // （复用 `CorruptedDataPage`，不新增错误变体）。
                if slotted.slot_count_exceeds_capacity() {
                    return Err(corrupted_data_page_slot_count_error(
                        old_row_id.page_id as u64,
                        slotted.slot_count(),
                    ));
                }
                let Some((slot, slot_index)) = slotted.get_slot_by_logical_id(old_row_id.slot_id)
                else {
                    return Err(crate::storage::StorageError::SlotNotFound(old_row_id));
                };
                // MS37 T5（T5）：**槽级有界读**——负载越界 ⇒ 明确的错误（不
                // 跳过该记录）。
                let Some(slot_data) = slotted.get_slot_data_checked(&slot) else {
                    return Err(corrupted_data_page_slot_error(
                        old_row_id.page_id as u64,
                        slot_index,
                        &slot,
                    ));
                };
                if slot_data.len() < VersionHeader::SIZE {
                    return Err(crate::storage::StorageError::Internal(format!(
                        "derived slot {:?} shorter than version header",
                        old_row_id
                    )));
                }
                Ok(overflow::TupleRef::from_slot_tuple(
                    &slot_data[VersionHeader::SIZE..],
                ))
            },
        )
        .await
        .map_err(|e| {
            WalError::RedoFailed(format!(
                "update redo: table '{}' derived slot {:?} read failed: {}",
                table_name, old_row_id, e
            ))
        })?;

    let slot_tuple = tuple_ref.resolve(buffer_pool).await.map_err(|e| {
        WalError::RedoFailed(format!(
            "update redo: table '{}' derived slot {:?} tuple assembly failed: {}",
            table_name, old_row_id, e
        ))
    })?;

    if slot_tuple != old_tuple {
        return Err(WalError::RedoFailed(format!(
            "update redo: table '{}' derived slot {:?} tuple mismatch with WAL old_tuple",
            table_name, old_row_id
        )));
    }

    Ok(old_row_id)
}

/// 恢复管理器
pub struct RecoveryManager;

/// MS62 T4：WAL 帧读取错误附 WAL 路径与「残缺/损坏」语义（打开失败消息
/// 点名 `.wal`）。`AuthFailed` 原样返回——错钥与篡改的定向指因不叠加路径
/// 语境（只读臂 `sealed_wal_auth_failure` 另行判别，既有文案逐字节不变）。
pub(crate) fn annotate_wal_read_error(wal_path: &Path, err: WalError) -> WalError {
    match err {
        WalError::AuthFailed => WalError::AuthFailed,
        other => WalError::IoError(format!(
            "WAL '{}' incomplete or corrupt: {other}",
            wal_path.display()
        )),
    }
}

impl RecoveryManager {
    /// 基础恢复：仅识别已提交/已回滚事务
    pub fn recover(db_path: &Path) -> Result<(HashSet<u64>, HashSet<u64>), WalError> {
        let wal_path = db_path.with_extension("wal");

        if !wal_path.exists() {
            return Ok((HashSet::new(), HashSet::new()));
        }

        let mut reader = WalReader::open(&wal_path)?;
        let records = reader.read_all()?;

        let mut committed_tx_ids = HashSet::new();
        let mut aborted_tx_ids = HashSet::new();

        for record in records {
            match record {
                WalRecord::Commit { tx_id, .. } | WalRecord::CommitTxn { tx_id, .. } => {
                    committed_tx_ids.insert(tx_id);
                }
                WalRecord::Abort { tx_id } | WalRecord::AbortTxn { tx_id } => {
                    aborted_tx_ids.insert(tx_id);
                }
                _ => {}
            }
        }

        Ok((committed_tx_ids, aborted_tx_ids))
    }

    /// 完整恢复：Redo committed 事务 + 清理 uncommitted 事务
    ///
    /// 策略：
    /// 1. 扫描 WAL 识别 committed/aborted/uncommitted 事务
    /// 2. Redo committed 事务的 Insert/Update 操作（幂等）
    /// 3. Mark uncommitted 事务的 tuple 为 aborted
    pub async fn full_recover(
        db_path: &Path,
        buffer_pool: Arc<BufferPool>,
        table_manager: Arc<TableManager>,
    ) -> Result<RecoveryResult, WalError> {
        Self::full_recover_inner(
            db_path,
            buffer_pool,
            table_manager,
            #[cfg(feature = "crypto")]
            None,
            // 公开入口保持基点行为（v1 错误文案面）：不附路径注释。
            false,
        )
        .await
    }

    /// 生产读写打开使用的入口（MS62 T4）：同一把密钥交给位点读取和 WAL
    /// reader；`annotate_wal_errors` 由打开方按 v2 配对锚是否生效传入——
    /// v2 打开的 WAL 帧读取错误附路径与「残缺/损坏」语义；v1 打开传
    /// `false`，错误文案与基点逐字节一致。
    #[cfg(feature = "crypto")]
    pub(crate) async fn full_recover_for_open(
        db_path: &Path,
        buffer_pool: Arc<BufferPool>,
        table_manager: Arc<TableManager>,
        cipher: Option<Arc<crate::storage::crypto::PageCipher>>,
        annotate_wal_errors: bool,
    ) -> Result<RecoveryResult, WalError> {
        Self::full_recover_inner(
            db_path,
            buffer_pool,
            table_manager,
            cipher,
            annotate_wal_errors,
        )
        .await
    }

    /// no-crypto 构建的生产读写打开入口（MS62 T4，语义同 crypto 变体）。
    #[cfg(not(feature = "crypto"))]
    pub(crate) async fn full_recover_for_open(
        db_path: &Path,
        buffer_pool: Arc<BufferPool>,
        table_manager: Arc<TableManager>,
        annotate_wal_errors: bool,
    ) -> Result<RecoveryResult, WalError> {
        Self::full_recover_inner(db_path, buffer_pool, table_manager, annotate_wal_errors).await
    }

    async fn full_recover_inner(
        db_path: &Path,
        buffer_pool: Arc<BufferPool>,
        table_manager: Arc<TableManager>,
        #[cfg(feature = "crypto")] cipher: Option<Arc<crate::storage::crypto::PageCipher>>,
        annotate_wal_errors: bool,
    ) -> Result<RecoveryResult, WalError> {
        let wal_path = db_path.with_extension("wal");

        if !wal_path.exists() {
            return Ok(RecoveryResult::default());
        }

        // 消费 checkpoint 位点。缺失、短于 16 字节、或以 `RTs1` 开头但不是
        // 56 字节 → None → 全量重放（0）。恰好 56 字节的 `RTs1` 认证失败则
        // 打开失败。其余不少于 16 字节按明文。有效位点只重放偏移 ≥ site 的
        // 数据记录；LSN 超出 WAL 长度时只作废 LSN，水位仍保留。
        #[cfg(feature = "crypto")]
        let site = super::checkpoint::read_site_file_with_cipher(
            &db_path.with_extension("checkpoint"),
            cipher.clone(),
        )?;
        #[cfg(not(feature = "crypto"))]
        let site = super::checkpoint::read_site_file(&db_path.with_extension("checkpoint"))?;
        let wal_len = std::fs::metadata(&wal_path)
            .map_err(|e| WalError::IoError(e.to_string()))?
            .len();
        let redo_from = match site {
            Some(s) if s.lsn <= wal_len => s.lsn,
            _ => 0,
        };
        // MS17-T02 Iter002（design D8）：水位独立于 redo_from 携带——代际失效
        // 的位点只作废 lsn 过滤，水位仍 ≤ 真实历史 max，推进分配器恒安全
        let checkpoint_tx_watermark = site.and_then(|s| s.tx_watermark);

        #[cfg(feature = "crypto")]
        // T4（ms60）：同一把密钥在决议查询中复用——这里 clone 留出原值。
        let mut reader = WalReader::open_with_cipher(&wal_path, cipher.clone())?;
        #[cfg(not(feature = "crypto"))]
        let mut reader = WalReader::open(&wal_path)?;
        // MS62 T4：v2 打开的 WAL 帧读取错误附 WAL 路径与「残缺/损坏」语义
        // （撕裂尾部显式失败且点名）。v1 打开不注释——打开失败文案与基点
        // 逐字节一致。
        let records = if annotate_wal_errors {
            reader
                .read_all_with_lsn()
                .map_err(|e| annotate_wal_read_error(&wal_path, e))?
        } else {
            reader.read_all_with_lsn()?
        };

        // T2（change 2026-10-04-external-review-gaps D2）：按记录类别判定
        // WAL 是否曾含事务记录——marker-only 空事务（Begin/Commit 无数据
        // 记录）同样为真；redo 是否实际发生与本判定解耦。
        // MS62 T2：身份帧与 `Checkpoint` 同视为非事务记录——空初态身份帧
        // 不得把干净库推入「恢复会话收敛」形态（零工作判定不变）。
        let wal_had_tx_records = records.iter().any(|(_, record)| {
            !matches!(
                record,
                WalRecord::Checkpoint { .. } | WalRecord::DbIdentity { .. }
            )
        });

        if records.is_empty() {
            return Ok(RecoveryResult {
                checkpoint_tx_watermark,
                ..Default::default()
            });
        }

        // Step 1: Classify transactions（分类始终覆盖全部记录，不因位点裁剪）
        let mut all_tx_ids = HashSet::new();
        let mut committed_tx_ids = HashSet::new();
        let mut aborted_tx_ids = HashSet::new();
        let mut data_records: Vec<(u64, &WalRecord)> = Vec::new();
        // change 2026-10-25-ms37-defect-ledger-closure
        // Iteration 006 / Cycle 000（T6）：窄化意图记录（随事务提交落地）。
        //
        // 收集**不因位点裁剪**：意图记录可能落在 checkpoint 位点**之前**，
        // 而「已提交但未发布」的窄化必须**仍**被发布（M5 的可观察要求）。
        let mut narrowing_intents: Vec<&WalRecord> = Vec::new();
        // change ms60-cross-file-commit Iteration 001 / Cycle 000（T4）：组
        // 准备登记——tx_id → (组 id, 主库路径)。与窄化意图同型：**不因位点
        // 裁剪**（组协议记录可能落在位点之前，决议判定仍需可见）。
        let mut prepared: HashMap<u64, (u64, String)> = HashMap::new();
        // MS65 Iter002（T10/R11）：改名意图收集（保持 LSN 序——多轮改名链的
        // 收敛与 redo 名翻译都按声明序解析）。**不因位点裁剪**（窄化意图同
        // 型纪律：已提交未收敛的改名必须仍被收敛——checkpoint 位点之前的
        // 意图随截断消失后无从收敛）。**显式**收集臂（分类 match 有 `_ => {}`
        // 兜底，漏加此臂会静默丢意图且编译不报错——W3b 先例同型纪律）。
        let mut rename_intents: Vec<(u64, &WalRecord)> = Vec::new();

        for (lsn, record) in &records {
            match record {
                WalRecord::BeginTxn { tx_id } => {
                    all_tx_ids.insert(*tx_id);
                }
                WalRecord::Commit { tx_id, .. } | WalRecord::CommitTxn { tx_id, .. } => {
                    committed_tx_ids.insert(*tx_id);
                }
                WalRecord::Abort { tx_id } | WalRecord::AbortTxn { tx_id } => {
                    aborted_tx_ids.insert(*tx_id);
                }
                WalRecord::Insert { .. } | WalRecord::Update { .. } | WalRecord::Delete { .. } => {
                    data_records.push((*lsn, record));
                }
                WalRecord::ColumnNarrowing { .. } => {
                    narrowing_intents.push(record);
                }
                // fix-batch-call-arg-and-drop-rewrite Iter001（D3）：V2 意图
                // 的**显式**收集臂——分类 match 有 `_ => {}` 兜底，漏加此臂
                // 会静默丢意图且编译不报错；W3b 的 RED→GREEN 即本臂的功能
                // 见证（无臂时重跑永不发生，损坏现场消失为假收敛）。
                WalRecord::ColumnNarrowingV2 { .. } => {
                    narrowing_intents.push(record);
                }
                // MS65 Iter002（T10/R11）：改名意图**显式**收集臂（W3b 先例
                // 同型纪律——无臂即静默丢意图）。
                WalRecord::TableRename { .. } => {
                    rename_intents.push((*lsn, record));
                }
                WalRecord::GroupPrepare {
                    tx_id,
                    group_id,
                    primary_path,
                } => {
                    prepared.insert(*tx_id, (*group_id, primary_path.clone()));
                }
                // 组决议落于主库 WAL；主库自身分类不需动作（D8）。
                WalRecord::GroupDecision { .. } => {}
                _ => {}
            }
        }

        let uncommitted_tx_ids: HashSet<u64> =
            all_tx_ids.difference(&committed_tx_ids).cloned().collect();
        let mut uncommitted_tx_ids: HashSet<u64> = uncommitted_tx_ids
            .difference(&aborted_tx_ids)
            .cloned()
            .collect();

        // Step 1.25 (change ms60-cross-file-commit Iteration 001 / Cycle 000
        // / T4)：**已准备未决事务的决议判定**——插在 uncommitted 计算（:814）
        // 与窄化发布（Step 1.5）之间：补提交事务必须先入 `committed_tx_ids`，
        // 窄化发布、`will_redo`、重放、tail 写回与索引重建才会覆盖它。
        //
        // 语义（R4/D8 消歧，权威 = proposal S2/S3/S4/A12 与 D8 中句）：
        // uncommitted ∩ prepared 按 group_id 直读主库 WAL 全量帧（S4 边界：
        // 不打开主库 `Database`、不取其排他锁）——
        // - 决议 commit → 该事务并入 `committed_tx_ids` 并移出 uncommitted
        //   （后续窄化发布 / will_redo / 重放 / tail / 重建按既有机制覆盖）；
        // - 决议 abort 或扫描成功无决议 → 既有中性化（留在 uncommitted 走
        //   `mark_uncommitted_aborted`）；
        // - 扫描失败（文件缺失 / 打开或读取 I/O 错误 / 帧损坏
        //   `ChecksumMismatch`/`IncompleteRecord` / 密封 `AuthFailed`）→ 新
        //   显式 `WalError` 变体点名组 id 与主库路径，打开失败（不静默单边
        //   判定）。
        // 加密库用打开密钥解封主库 WAL（与参与者位点读取同一把）。
        // 无准备记录的事务不触发任何决议查询（R12）。
        {
            let mut decision_groups: HashMap<u64, (&String, Vec<u64>)> = HashMap::new();
            for (tx_id, (group_id, primary_path)) in &prepared {
                if uncommitted_tx_ids.contains(tx_id) {
                    decision_groups
                        .entry(*group_id)
                        .or_insert_with(|| (primary_path, Vec::new()))
                        .1
                        .push(*tx_id);
                }
            }
            let mut promoted: Vec<u64> = Vec::new();
            for (group_id, (primary_path, tx_ids)) in decision_groups {
                match Self::query_group_decision(
                    primary_path,
                    group_id,
                    #[cfg(feature = "crypto")]
                    cipher.clone(),
                )
                .await
                {
                    Ok(Some(GroupVerdict::Commit)) => promoted.extend(tx_ids),
                    Ok(Some(GroupVerdict::Abort)) | Ok(None) => {}
                    Err(reason) => {
                        return Err(WalError::GroupDecisionUnavailable {
                            group_id,
                            primary_path: primary_path.clone(),
                            reason: reason.to_string(),
                        });
                    }
                }
            }
            for tx_id in promoted {
                uncommitted_tx_ids.remove(&tx_id);
                committed_tx_ids.insert(tx_id);
            }
        }

        // Step 1.5 (change 2026-10-25-ms37-defect-ledger-closure
        // Iteration 006 / Cycle 000 / T6)：**发布已提交的窄化意图**——排在
        // 重放**之前**。
        //
        // 活布局的列定义决定重放与索引重建的**解码宽度** ⇒ 必须先发布（切换
        // 活布局），再重放；否则窄行按**旧**布局解码 ⇒ 按位置错读（ISS25）。
        // 事务**未提交**（中止 / 未提交）的意图**不发布**。
        //
        // 本阶段是**新增的前置阶段**——既有阶段序（W1 → 重放 → W4 → W3）不变。
        for record in &narrowing_intents {
            // fix-batch-call-arg-and-drop-rewrite Iter001（D3）：Step 1.5
            // **双变体**——V2（0x0E）携带被删列名，名义发布；V1（0x0A）
            // 无名，`None` 交由改写本体的 v1 fallback 臂（D5）。
            let (tx_id, table_name, removed_column_index, new_column_count, surviving_checks, dropped_column_name) =
                match record {
                    WalRecord::ColumnNarrowingV2 {
                        tx_id,
                        table_name,
                        removed_column_index,
                        new_column_count,
                        dropped_column_name,
                        surviving_checks,
                    } => (
                        tx_id,
                        table_name,
                        removed_column_index,
                        new_column_count,
                        surviving_checks,
                        Some(dropped_column_name.as_str()),
                    ),
                    WalRecord::ColumnNarrowing {
                        tx_id,
                        table_name,
                        removed_column_index,
                        new_column_count,
                        surviving_checks,
                    } => (tx_id, table_name, removed_column_index, new_column_count, surviving_checks, None),
                    _ => continue,
                };
            if !committed_tx_ids.contains(tx_id) {
                continue;
            }
            // MS63 Iter003（D13）：意图记录携带的存活清单透传——载荷尾段
            // 存在时恢复发布在列数刷盘前更新目录约束节；`None`（清单未
            // 变化，含旧版本记录）不触碰约束节。
            table_manager
                .publish_column_narrowing(
                    table_name,
                    *removed_column_index,
                    *new_column_count,
                    surviving_checks.as_deref(),
                    dropped_column_name,
                )
                .await
                .map_err(|e| {
                    WalError::RedoFailed(format!(
                        "publish committed column narrowing of table '{}': {e}",
                        table_name
                    ))
                })?;
        }

        // Step 1.5b (MS65 Iter002 / T10 / R11)：**发布已提交的改名意图**——
        // 仍排在重放**之前**（重放按表名解析目标表；改名后的插入以新名在
        // WAL 中，未收敛则解析失败）。按 LSN 序逐条收敛（幂等——目录已新名
        // = 零写确认；仍旧名 = 重做六步的目录面 2–6），并保留**已提交意图
        // 序表**供 redo 名翻译：改名前提交的 data 记录携带旧名，重放时按意
        // 图序折叠为最终名（零数据搬移——同一批数据页与树，row_id 位置有效；
        // 按名收敛后只有最终名可解析；折叠模型对改名回退 t→t2→t 同样成立，
        // 链式 map 不成立）。事务**未提交**（中止 / 提交点未达）的意图**不
        // 发布**——目录改写仅存脏页，崩溃后旧名保留零半状态（S23 态 A 的
        // 依据）。
        let mut committed_renames: Vec<(String, String)> = Vec::new();
        for (_lsn, record) in &rename_intents {
            let WalRecord::TableRename {
                tx_id,
                old_name,
                new_name,
            } = record
            else {
                continue;
            };
            if !committed_tx_ids.contains(tx_id) {
                continue;
            }
            table_manager
                .converge_rename(old_name, new_name)
                .await
                .map_err(|e| {
                    WalError::RedoFailed(format!(
                        "converge committed table rename '{}' -> '{}': {e}",
                        old_name, new_name
                    ))
                })?;
            // MS65 Iter002 rework（T10-R3/D18）：收敛成功的已提交意图进入新
            // 会话登记——重开后的守卫（pending 改名名守卫）经登记继续拒绝
            // 旧名同名复用（跨重开守卫连续性），至 checkpoint 发布收敛撤回
            // （`publish_committed_renames` 既有 forget）释放名字。登记是纯
            // 内存操作，不引入新的持久化面；未提交意图不进入本循环（既有
            // `committed_tx_ids` 过滤不变）。
            table_manager.register_committed_rename(old_name, new_name);
            committed_renames.push((old_name.clone(), new_name.clone()));
        }

        // Step 2: Redo committed transactions after the checkpoint site
        // （K05 显式化：任何 redo 失败立即返回 Err，不再静默吞掉）
        //
        // D10 (R-T0b-R7) 门控：存在 lsn >= redo_from 的已提交 data 记录
        // ⟺ redo_count > 0。该形态下重放完全不消费磁盘 B-Tree（撕裂树
        // 基座上任何读都不健全）：Update 的 old_row_id 由磁盘版本多映射
        // 派生，PK 索引由重放后的重建统一负责（R-T0b-R8）。无重放时
        // （redo_count == 0）保持既有路径逐字节不变。
        let will_redo = data_records
            .iter()
            .any(|(lsn, record)| committed_tx_ids.contains(&record.tx_id()) && *lsn >= redo_from);

        let mut ctx = if will_redo {
            let pk_versions = build_pk_version_maps(&buffer_pool, &table_manager).await?;
            RedoContext {
                table_last_page: HashMap::new(),
                pk_versions: Some(pk_versions),
            }
        } else {
            RedoContext::new()
        };
        let mut redo_count = 0;
        for (lsn, record) in &data_records {
            let tx_id = record.tx_id();
            if committed_tx_ids.contains(&tx_id) && *lsn >= redo_from {
                // MS65 Iter002（T10）：Step 1.5b 的名翻译——改名前提交的记录
                // 携带旧名，重放按意图序折叠出的最终名解析（零数据搬移：
                // row_id 位置与数据面不变，只换解析键）。无改名库为空表，
                // 折叠零开销、行为零变化。
                Self::redo_record(
                    record,
                    &buffer_pool,
                    &table_manager,
                    &mut ctx,
                    &committed_renames,
                )
                .await?;
                redo_count += 1;
            }
        }

        // change 2026-10-03-recovery-tail-persistence T1-R1：重放推进的内存
        // tail 写回 catalog（redo 循环后、mark_uncommitted_aborted 前）。
        if redo_count > 0 {
            Self::persist_replayed_tails(&table_manager).await?;
        }

        // change 2026-12-21-ms69-default-isolation-concurrency Iteration 004
        // （T11/D10）：恢复期提交标记回填——事务内 checkpoint 刷出的未提交
        // 页槽（commit_tx_id = None）在提交后崩溃时，WAL 已判提交（含
        // Step 1.25 promoted 成员）但脏页丢失；回填 `commit_tx_id =
        // Some(create_tx_id)`，覆盖 redo_count == 0 与 > 0 两条路径。
        Self::backfill_committed_headers(&committed_tx_ids, &buffer_pool, &table_manager)
            .await?;

        // change 2026-12-06-committed-tombstone-recovery（D2、D3）：「已知未提交」
        // 集合在 Step 1.25 之后构造一次，Step 3 的中和与 Step 4 的重建门控共用
        // 同一个集合——有 Begin 无 Commit，或有 Abort 无 Commit，再减去已提交
        // 的（先 abort 后 commit 的误用因此不被中和，它的数据记录会被重放）。
        let mut known_uncommitted_tx_ids: HashSet<u64> =
            uncommitted_tx_ids.union(&aborted_tx_ids).copied().collect();
        known_uncommitted_tx_ids.retain(|tx_id| !committed_tx_ids.contains(tx_id));

        // Step 3: Mark uncommitted tuples as aborted
        Self::mark_uncommitted_aborted(&known_uncommitted_tx_ids, &buffer_pool, &table_manager)
            .await?;

        // Step 4 (R-T0b-R8, D10)：有重放时从最终数据页重建各表 PK 索引并
        // 换入（redo_count == 0 的 clean 打开零变化——不进入重建路径）
        //
        // change 2026-12-06-committed-tombstone-recovery（D3）：门控放宽为
        // 「有重放**或**已知未提交集合非空」——未结束事务对索引的改动（新条目、
        // 被移除的条目）可能已随页驱逐落盘，而 WAL 里没有它的已提交数据记录，
        // 重开时不发生重放，只有重建能把索引修回来。判据取集合是否非空而不
        // 是中和了多少个版本：同一条 WAL 重复恢复时结论必须相同，不能因为
        // 部分已中和的页被刷盘而漏掉重建。
        if redo_count > 0 || !known_uncommitted_tx_ids.is_empty() {
            Self::rebuild_pk_indexes(
                &buffer_pool,
                &table_manager,
                &committed_tx_ids,
                &known_uncommitted_tx_ids,
            )
            .await?;
        }

        Ok(RecoveryResult {
            committed_tx_ids,
            aborted_tx_ids,
            uncommitted_tx_ids,
            redo_count,
            checkpoint_tx_watermark,
            wal_had_tx_records,
        })
    }

    /// change ms60-cross-file-commit Iteration 001 / Cycle 000（T4）：按
    /// group_id 在主库 WAL 全量帧中查找组决议。
    ///
    /// 直读主库 WAL 文件（S4 边界：不打开主库 `Database`、不取其排他锁）；
    /// 加密库用打开密钥解封（与参与者位点读取同一把密钥）。返回 `Ok(None)`
    /// = 干净扫描无决议（中性化分支）；扫描错误（文件缺失 / I/O / 帧损坏 /
    /// 认证失败）向上传播，由调用方归并为点名组 id 与主库路径的显式失败
    /// （不静默）。全量扫描是「完整 Ok / 中途错误 Err」的天然判据——决议后
    /// 的帧损坏同样构成不可判定。
    async fn query_group_decision(
        primary_path: &str,
        group_id: u64,
        #[cfg(feature = "crypto")] cipher: Option<Arc<crate::storage::crypto::PageCipher>>,
    ) -> Result<Option<GroupVerdict>, WalError> {
        let wal_path = Path::new(primary_path).with_extension("wal");
        #[cfg(feature = "crypto")]
        let mut reader = WalReader::open_with_cipher(&wal_path, cipher)?;
        #[cfg(not(feature = "crypto"))]
        let mut reader = WalReader::open(&wal_path)?;
        let records = reader.read_all_with_lsn()?;
        for (_lsn, record) in &records {
            if let WalRecord::GroupDecision {
                group_id: found,
                verdict,
                ..
            } = record
            {
                if *found == group_id {
                    return Ok(Some(*verdict));
                }
            }
        }
        Ok(None)
    }

    /// change 2026-10-03-recovery-tail-persistence T1-R1：恢复收尾把重放推进
    /// 的内存 `data_page_tail` 写回 catalog。
    ///
    /// 写回集合来源 = catalog 表清单 + 内存/持久 tail 差异比较，不依赖
    /// 「重放臂经过某函数」的结构断言——任意写入臂（含直调
    /// `write_tuple_to_data_page` 的 Delete 墓碑臂）推进过内存 tail 的表，
    /// 内存值即与打开时装载的持久值分叉而被覆盖；未发生新页分配的表二者
    /// 相等，差异比较自然跳过。失败显式 `RedoFailed`（K05 语义不变）。
    async fn persist_replayed_tails(table_manager: &Arc<TableManager>) -> Result<(), WalError> {
        let rows = table_manager.catalog().scan_tables().await.map_err(|e| {
            WalError::RedoFailed(format!("persist data_page_tail: scan_tables failed: {e}"))
        })?;
        for row in rows {
            if row.kind != CatalogKind::Table {
                continue;
            }
            let meta = table_manager
                .get_table(&row.table_name)
                .await
                .map_err(|e| {
                    WalError::RedoFailed(format!(
                        "persist data_page_tail of table '{}': get_table failed: {e}",
                        row.table_name
                    ))
                })?;
            let mem_tail = meta.data_page_tail.lock().unwrap().0 as u32;
            if mem_tail != row.data_page_tail {
                table_manager
                    .catalog()
                    .update_table_tail(&row.table_name, mem_tail)
                    .await
                    .map_err(|e| {
                        WalError::RedoFailed(format!(
                            "persist data_page_tail of table '{}' after redo: {e}",
                            row.table_name
                        ))
                    })?;
            }
        }
        Ok(())
    }

    /// 重放单条 WAL 记录
    ///
    /// 表缺失或页/索引操作失败时显式报错（K05：恢复不再静默吞错）
    ///
    /// T0b 位置寻址重放：Insert/Update 不再走 `write_tuple_to_data_page`
    /// 追加到当前 tail，而是按 WAL 记录的 `row_id` 写入（已存在跳过、
    /// 稠密落位校验、未初始化页 init）。Update 重建 `next_version` 链
    /// （`old_row_id` 派生）。Delete 双步：索引清理 + 墓碑。页间切换由
    /// `RedoContext::table_last_page` 重建 next 链。
    ///
    /// D10 (R-T0b-R7)：存在重放（`ctx.pk_versions` 在位）时三臂 B-Tree
    /// 自由——Update 的 `old_row_id` 由磁盘版本多映射派生，判重与索引
    /// 维护移至重放后的 PK 索引重建（R-T0b-R8）；`redo_count == 0` 的
    /// 打开维持既有磁盘树路径不变。
    /// change 2026-10-03-practical-core-gaps T11（R6）：redo 目标表 lookup
    /// 失败的错误面分类——`StorageError::TableNotFound`（WAL 已提交记录引用
    /// 的表在 catalog 中缺失；最可能原因为上次关闭未经 checkpoint：lib 句柄
    /// 未 `close()` 即 drop、未持久化 DDL 随脏页丢失）输出定向指因文案并
    /// 明示打开拒绝；其余错误维持既有归并文案逐字节不变。仍走
    /// `WalError::RedoFailed`（失败类别不变：redo 中止、打开拒绝、不跳过
    /// 不丢弃不可重放记录——K05）。
    fn redo_table_lookup_error(table_name: &str, err: StorageError) -> WalError {
        match err {
            StorageError::TableNotFound(_) => WalError::RedoFailed(format!(
                "table '{table_name}' referenced by committed WAL records is missing from the catalog; the most likely cause is that the last session closed without a checkpoint (e.g. a lib handle dropped without close(), losing un-persisted DDL with its dirty pages); the database cannot be opened and no records were skipped"
            )),
            other => WalError::RedoFailed(format!(
                "table '{table_name}' lookup failed during redo: {other}"
            )),
        }
    }

    async fn redo_record(
        record: &WalRecord,
        buffer_pool: &Arc<BufferPool>,
        table_manager: &Arc<TableManager>,
        ctx: &mut RedoContext,
        // MS65 Iter002（T10/R11）：已提交改名意图序表（LSN 序）——重放记录的
        // 表名按序折叠为最终名（Step 1.5b 同源；折叠模型对改名回退成立）。
        committed_renames: &[(String, String)],
    ) -> Result<(), WalError> {
        // 单跳折叠：意图序表上把记录名替换为最终名（map 键值同为最终名会
        // 在改名回退下自环——折叠模型不建 map）。
        fn resolve_name<'a>(
            renames: &'a [(String, String)],
            record_name: &'a str,
        ) -> &'a str {
            let mut cur = record_name;
            for (old, new) in renames {
                if cur == old.as_str() {
                    cur = new.as_str();
                }
            }
            cur
        }
        match record {
            WalRecord::Insert {
                table_name,
                row_id,
                tuple_data,
                tx_id,
            } => {
                let table_name = resolve_name(committed_renames, table_name);
                let table_meta = table_manager
                    .get_table(table_name)
                    .await
                    .map_err(|e| Self::redo_table_lookup_error(table_name, e))?;

                // 1. 位置寻址写入。header 用已提交编码（create == commit ==
                // tx）：redo 只重放已提交事务，与运行期 commit 传播语义一致；
                // R6 扫描去重（superseder 需 commit_tx_id = Some）与 R8 重建
                // 谓词都依赖该编码。
                let version_header = VersionHeader::new(*tx_id, Some(*tx_id));
                redo_tuple_at_row_id(
                    buffer_pool,
                    &table_meta,
                    *row_id,
                    &version_header,
                    tuple_data,
                    ctx,
                )
                .await?;

                // 2. 索引维护——D10 (R-T0b-R7)：重放形态下 B-Tree 自由，
                // 位置写入后向多映射追加版本；判重职责移至重放后的重建
                // （R-T0b-R8，K05 保持）。redo_count == 0 维持磁盘树路径。
                // T8-R2：无键版本按 tuple 原始字节入 keyless 桶。
                if ctx.is_deindexed() {
                    let maps = ctx.pk_versions.as_mut().expect("deindexed mode");
                    match extract_pk_key(&table_meta, tuple_data) {
                        Some(key) => {
                            let candidates = maps
                                .keyed
                                .entry(table_name.to_string())
                                .or_default()
                                .entry(key)
                                .or_default();
                            insert_row_id_sorted(candidates, *row_id);
                        }
                        None => {
                            let candidates = maps
                                .keyless
                                .entry(table_name.to_string())
                                .or_default()
                                .entry(tuple_data.clone())
                                .or_default();
                            insert_row_id_sorted(candidates, *row_id);
                        }
                    }
                    return Ok(());
                }
                let key = match extract_pk_key(&table_meta, tuple_data) {
                    Some(k) => k,
                    None => {
                        return Err(WalError::RedoFailed(format!(
                            "insert redo: table '{}' PK extraction failed",
                            table_name
                        )))
                    }
                };
                match table_meta.index_manager.search(&key).await.map_err(|e| {
                    WalError::RedoFailed(format!(
                        "insert redo index search in '{}' failed: {}",
                        table_name, e
                    ))
                })? {
                    Some(existing_rid) if existing_rid == *row_id => {
                        // 同位：幂等跳据（crash-during-recovery re-entry）
                    }
                    Some(other) => {
                        return Err(WalError::RedoFailed(format!(
                            "insert redo: table '{}' key already mapped to {:?}, \
                             WAL row_id {:?}",
                            table_name, other, row_id
                        )));
                    }
                    None => {
                        table_meta
                            .index_manager
                            .insert(&key, *row_id)
                            .await
                            .map_err(|e| {
                                WalError::RedoFailed(format!(
                                    "insert redo index insert in '{}' failed: {}",
                                    table_name, e
                                ))
                            })?;
                    }
                }
                Ok(())
            }
            WalRecord::Update {
                table_name,
                row_id,
                old_tuple,
                new_tuple,
                tx_id,
                ..
            } => {
                let table_name = resolve_name(committed_renames, table_name);
                let table_meta = table_manager
                    .get_table(table_name)
                    .await
                    .map_err(|e| Self::redo_table_lookup_error(table_name, e))?;

                // 1. 从 old_tuple 解 PK → 派生 old_row_id。
                //    D10 (R-T0b-R7)：重放形态下经多映射派生（max rid <
                //    record.row_id + old_tuple 逐字节校验，K05）；T8-R2：
                //    old_tuple 无键时按 tuple 原始字节从 keyless 桶取候选集；
                //    否则磁盘树 search（redo_count == 0 既有路径，无键仍
                //    RedoFailed——该分支对重放记录不可达）。
                let old_key = extract_pk_key(&table_meta, old_tuple);
                let old_row_id = if ctx.is_deindexed() {
                    let maps = ctx.pk_versions.as_ref().expect("deindexed mode");
                    let candidates: &[RowId] = match &old_key {
                        Some(key) => maps
                            .keyed
                            .get(table_name)
                            .and_then(|m| m.get(key))
                            .map(|v| v.as_slice())
                            .unwrap_or(&[]),
                        None => maps
                            .keyless
                            .get(table_name)
                            .and_then(|m| m.get(old_tuple))
                            .map(|v| v.as_slice())
                            .unwrap_or(&[]),
                    };
                    derive_old_row_id(buffer_pool, table_name, candidates, *row_id, old_tuple)
                        .await?
                } else {
                    let old_key = old_key.ok_or_else(|| {
                        WalError::RedoFailed(format!(
                            "update redo: table '{}' old PK extraction failed",
                            table_name
                        ))
                    })?;
                    table_meta
                        .index_manager
                        .search(&old_key)
                        .await
                        .map_err(|e| {
                            WalError::RedoFailed(format!(
                                "update redo index search in '{}' failed: {}",
                                table_name, e
                            ))
                        })?
                        .ok_or_else(|| {
                            WalError::RedoFailed(format!(
                                "update redo: table '{}' old key not in index",
                                table_name
                            ))
                        })?
                };

                // 2. 新版本头 = 已提交编码 + next_version(old_row_id)
                //    （commit 语义同 Insert 臂——R6 压制与 R8 谓词依赖）
                let version_header =
                    VersionHeader::new(*tx_id, Some(*tx_id)).with_next_version(old_row_id);

                // 3. 位置寻址写入新版本
                redo_tuple_at_row_id(
                    buffer_pool,
                    &table_meta,
                    *row_id,
                    &version_header,
                    new_tuple,
                    ctx,
                )
                .await?;

                // 4. 索引维护——D10 (R-T0b-R7)：重放形态下向多映射追加新
                // 版本，索引由重建统一负责；redo_count == 0 维持磁盘树 update。
                // T8-R2：无键新版本按 tuple 原始字节入 keyless 桶。
                if ctx.is_deindexed() {
                    let maps = ctx.pk_versions.as_mut().expect("deindexed mode");
                    match extract_pk_key(&table_meta, new_tuple) {
                        Some(new_key) => {
                            let candidates = maps
                                .keyed
                                .entry(table_name.to_string())
                                .or_default()
                                .entry(new_key)
                                .or_default();
                            insert_row_id_sorted(candidates, *row_id);
                        }
                        None => {
                            let candidates = maps
                                .keyless
                                .entry(table_name.to_string())
                                .or_default()
                                .entry(new_tuple.clone())
                                .or_default();
                            insert_row_id_sorted(candidates, *row_id);
                        }
                    }
                } else {
                    let new_key = match extract_pk_key(&table_meta, new_tuple) {
                        Some(k) => k,
                        None => {
                            return Err(WalError::RedoFailed(format!(
                                "update redo: table '{}' new PK extraction failed",
                                table_name
                            )))
                        }
                    };
                    table_meta
                        .index_manager
                        .update(&new_key, *row_id)
                        .await
                        .map_err(|e| {
                            WalError::RedoFailed(format!(
                                "update redo index update in '{}' failed: {}",
                                table_name, e
                            ))
                        })?;
                }
                Ok(())
            }
            WalRecord::Delete {
                table_name,
                row_id,
                tx_id,
                ..
            } => {
                let table_name = resolve_name(committed_renames, table_name);
                let table_meta = table_manager
                    .get_table(table_name)
                    .await
                    .map_err(|e| Self::redo_table_lookup_error(table_name, e))?;

                // 1. 索引清理：find_key_by_row_id → delete。
                //    D10 (R-T0b-R7)：重放形态下 B-Tree 自由（索引由重建统一
                //    负责）；redo_count == 0 维持既有路径。
                if !ctx.is_deindexed() {
                    if let Some(key) = table_meta.index_manager.find_key_by_row_id(*row_id).await {
                        table_meta.index_manager.delete(&key).await.map_err(|e| {
                            WalError::RedoFailed(format!(
                                "delete redo of table '{}' row {:?} failed: {}",
                                table_name, row_id, e
                            ))
                        })?;
                    }
                }

                // 2. 墓碑：写独立墓碑 slot（MS09 Iter000 D3，镜像运行期
                //    delete.rs 形态）——create_tx = record.tx_id（redo 只重放
                //    已提交事务，重放出的墓碑即已提交删除）、SENTINEL、
                //    next → 被删 rid。被删 rid 的 SlotNotFound 容错镜像运行
                //    期探测（delete.rs）：slot 缺失时不写墓碑（仅索引清理）。
                //    幂等性由 redo 单次性 + 重复 slot 无害性保障（重复墓碑
                //    经扫描去重「最新创建者胜出」收敛）。
                match buffer_pool.read_version_header(*row_id).await {
                    Ok(_) => {
                        let tombstone = VersionHeader::new(*tx_id, None)
                            .with_next_version(*row_id)
                            .mark_deleted();
                        write_tuple_to_data_page(buffer_pool, &table_meta, &tombstone, &[])
                            .await
                            .map_err(|e| {
                                WalError::RedoFailed(format!(
                                    "delete redo tombstone slot write in '{}' row {:?} failed: {}",
                                    table_name, row_id, e
                                ))
                            })?;
                    }
                    Err(crate::storage::StorageError::SlotNotFound(_)) => {
                        // SlotNotFound 跳过（delete.rs 运行期容错对齐）
                    }
                    Err(e) => {
                        return Err(WalError::RedoFailed(format!(
                            "delete redo read_version_header in '{}' row {:?} failed: {}",
                            table_name, row_id, e
                        )));
                    }
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// MS10-T02 Iter000 004-rework (R-T0b-R8, D10)：重放完成后从最终数据页
    /// 重建各表 PK 索引并换入（门控 `redo_count > 0`）。
    ///
    /// 撕裂树教训（Plan Review 3 独立复现）：中位点 checkpoint 后页驱逐按
    /// LRU 而非树拓扑刷盘，磁盘树含洞/孤儿——恢复对其任何消费都不健全。
    /// 重建只信任数据页：
    ///
    /// 1. 新建空 `IndexManager`（先于旧树释放分配——新树永不复用本表旧树页）；
    /// 2. 一遍扫描数据页链：slot → (rid, header, PK key)，收集所有被
    ///    `next_version` 指向的 rid（链内部）；
    /// 3. 对每个链尾沿 next_version 回溯，取第一个「已提交 ∧ 非墓碑」版本：
    ///    运行期已提交落盘编码 commit_tx_id = Some(tx)；崩溃前被驱逐的未
    ///    提交副本 commit_tx_id = None，以 create_tx ∈ committed_tx_ids 判定
    ///    （重放只写已提交编码，R7）。墓碑（change 2026-12-06
    ///    committed-tombstone-recovery 的 D1，与运行期扫描的抑制规则同源——
    ///    `superseder_suppresses` 按「删除者是否在活跃集合」抑制整条链，
    ///    重开后没有活跃事务，扫描总是隐藏这样的行）：创作者 ∈
    ///    committed_tx_ids → 提交删除，整行不建条目；创作者 ∈ 已知未提交集合
    ///    → 未提交删除，继续回溯；创作者在当前 WAL 里没有任何记录（提交记录
    ///    已被 checkpoint 截断）→ 提交删除，整行不建条目。
    ///    同值第二条目 → 显式报错（K05 判重职责自 redo 移至此处；MS66
    ///    D8/T5 起按完整 PK 值 `Value::equals` 判重——哈希派生键下碰撞值
    ///    两行都建条目，同值跨链才报错）；
    /// 4. 批量 insert 新索引 → 换入 → `update_table_root` 持久化新根
    ///    （重建根与数据页自洽；后续运行期 split 经 R5 上下文可达）；
    /// 5. 旧树洞容忍收集 + free（失败 warn + 放弃，先例 drop_table）。
    async fn rebuild_pk_indexes(
        buffer_pool: &Arc<BufferPool>,
        table_manager: &Arc<TableManager>,
        committed_tx_ids: &HashSet<u64>,
        known_uncommitted_tx_ids: &HashSet<u64>,
    ) -> Result<(), WalError> {
        let tables = table_manager.catalog().scan_tables().await.map_err(|e| {
            WalError::RedoFailed(format!("index rebuild catalog scan failed: {}", e))
        })?;

        for row in tables {
            // MS21 Iter005 (T5-a/D12): view-definition rows carry no index
            // trees — skip (no TableMeta exists for them).
            if row.kind == CatalogKind::View {
                continue;
            }
            let table_name = row.table_name.clone();
            let meta = table_manager.get_table(&table_name).await.map_err(|e| {
                WalError::RedoFailed(format!(
                    "index rebuild: table '{}' lookup failed: {}",
                    table_name, e
                ))
            })?;

            // MS23 Iter001 (2.8/D9) + MS66 Iter002（T9/D5）：qualifying 唯一
            // 集合 = 旧 positional 规则（INT ∧ unique ∧ 非 PK，升序列序）+
            // catalog 扩展唯一约束节登记项——与 `open_or_init` 同源同节
            // （闭合 design「两处合格判据」风险）。每项规格 = (键列清单,
            // 判重点名名)。
            let cols = table_manager
                .catalog()
                .scan_columns(&table_name)
                .await
                .map_err(|e| {
                    WalError::RedoFailed(format!(
                        "index rebuild: scan_columns for '{}' failed: {}",
                        table_name, e
                    ))
                })?;
            // 规格表 = positional 项（升序列序，ordinal = unique_roots 位）+
            // 扩展项（登记序，ordinal = 扩展节位），顺序与
            // `TableMeta.unique_indexes` / 重建树清单一致。
            let mut unique_specs: Vec<(Vec<usize>, String, bool, usize)> = cols
                .iter()
                .enumerate()
                .filter(|(idx, c)| {
                    c.unique
                        && matches!(c.column_type, ColumnType::Int)
                        && *idx != row.pk_index as usize
                })
                .enumerate()
                .map(|(ordinal, (idx, c))| (vec![idx], c.column_name.clone(), false, ordinal))
                .collect();
            for (ext_ordinal, constraint) in row.unique_constraints.iter().enumerate() {
                let names: Vec<String> = constraint
                    .columns
                .iter()
                    .map(|&c| meta.columns[c as usize].0.clone())
                .collect();
                unique_specs.push((
                    constraint.columns.iter().map(|&c| c as usize).collect(),
                    names.join(", "),
                    true,
                    ext_ordinal,
                ));
            }

            // 1. 新索引实例（PK + 逐唯一列 + 逐登记二级索引；先分配，后释放旧树）
            let bp = buffer_pool.clone();
            let new_index = Arc::new(
                tokio::task::spawn_blocking(move || IndexManager::new(bp))
                    .await
                    .map_err(|e| WalError::RedoFailed(format!("index rebuild join error: {}", e)))?
                    .map_err(|e| {
                        WalError::RedoFailed(format!(
                            "index rebuild init for '{}' failed: {}",
                            table_name, e
                        ))
                    })?,
            );
            // MS66 Iter002（T9/D5）：positional 与扩展条目都重建专属树，各自
            // 携带登记槽位（换入后 attach_index_catalog_contexts 按槽位挂接，
            // 根写回按槽位走各自 catalog 段）。
            let mut new_unique_indexes: Vec<UniqueIndexMeta> = Vec::new();
            for (columns, _, is_ext, ordinal) in unique_specs.iter() {
                let bp = buffer_pool.clone();
                let uindex = Arc::new(
                    tokio::task::spawn_blocking(move || IndexManager::new(bp))
                        .await
                        .map_err(|e| {
                            WalError::RedoFailed(format!("index rebuild join error: {}", e))
                        })?
                        .map_err(|e| {
                            WalError::RedoFailed(format!(
                                "index rebuild unique init for '{}' failed: {}",
                                table_name, e
                            ))
                        })?,
                );
                let slot = if *is_ext {
                    CatalogRootSlot::UniqueConstraint {
                        table: table_name.clone(),
                        ordinal: *ordinal,
                    }
                } else {
                    CatalogRootSlot::Unique {
                        table: table_name.clone(),
                        ordinal: *ordinal,
                    }
                };
                new_unique_indexes.push(UniqueIndexMeta {
                    columns: columns.clone(),
                    index: uindex,
                    slot,
                });
            }
            // MS21 Iter002 (T2-e/D8)：为 catalog 登记的每个二级索引新建空树
            // （creation order，与登记段序列化序一致）。重建树不带 catalog
            // 上下文（换入后由 attach_index_catalog_contexts 统一挂接）。
            let mut new_secondary_indexes: Vec<SecondaryIndexMeta> = Vec::new();
            for entry in &row.secondary_indexes {
                let bp = buffer_pool.clone();
                let sindex = Arc::new(
                    tokio::task::spawn_blocking(move || IndexManager::new(bp))
                        .await
                        .map_err(|e| {
                            WalError::RedoFailed(format!("index rebuild join error: {}", e))
                        })?
                        .map_err(|e| {
                            WalError::RedoFailed(format!(
                                "index rebuild secondary init for '{}' failed: {}",
                                table_name, e
                            ))
                        })?,
                );
                new_secondary_indexes.push(SecondaryIndexMeta {
                    name: entry.name.clone(),
                    column_index: entry.column_index as usize,
                    generation: entry.generation,
                    extra_column_indexes: entry
                        .extra_column_indexes
                        .iter()
                        .map(|index| *index as usize)
                        .collect(),
                    index: sindex,
                });
            }

            // 提取与判重的每条目输入：键列清单（派生）与点名名（跨链重复
            // 报错文案——positional 保持列名形态，扩展条目为列名清单拼接）。
            let extract_specs: Vec<Vec<usize>> =
                unique_specs.iter().map(|(c, _, _, _)| c.clone()).collect();
            let unique_spec_names: Vec<String> =
                unique_specs.iter().map(|(_, n, _, _)| n.clone()).collect();

            // 2. 扫描最终数据页（装配后在闭包外一次派生 PK/唯一/二级键）
            let mut slots: RebuildSlots = HashMap::new();
            let mut pointed: HashSet<RowId> = HashSet::new();
            let mut page_id = Some(meta.data_page_head);
            while let Some(pid) = page_id {
                // MS37 T5（T5）：扫描类的**跳过记录**——跳过必须被报出（不得
                // 静默）。记录在页闭包内收集、闭包外报出。
                let mut skips: Vec<RecoverySkip> = Vec::new();
                let (next_page, page_slots) = buffer_pool
                    .with_page_data(pid, |data| -> RebuildScanPage {
                        let slotted = SlottedPageRef::new(data);
                        let mut page_slots = Vec::new();
                        // MS37 T5（T5）：**页级判据前置**——页头声称的槽数
                        // 超出该页的槽目录容量时，取槽的定位算术整数下溢 ⇒
                        // 越界切片 panic ⇒ 进程 abort。扫描类跳过**整页**并
                        // 报出，其余页继续重建。
                        if slotted.slot_count_exceeds_capacity() {
                            skips.push(RecoverySkip::Page {
                                page_id: pid.0,
                                slot_count: slotted.slot_count(),
                            });
                            return Ok((slotted.header().next_page_id, page_slots));
                        }
                        for index in 0..slotted.slot_count() {
                            let Some(slot) = slotted.get_slot(index) else {
                                continue;
                            };
                            // MS37 T5（T5）：**槽级有界读**——负载越界时跳过
                            // 该槽并报出（扫描类），其余槽继续重建索引。
                            let Some(slot_data) = slotted.get_slot_data_checked(&slot) else {
                                skips.push(RecoverySkip::Slot {
                                    page_id: pid.0,
                                    slot_index: index,
                                    offset: slot.offset as usize,
                                    length: slot.length as usize,
                                });
                                continue;
                            };
                            if slot_data.len() < VersionHeader::SIZE {
                                continue;
                            }
                            let Some(vh) =
                                VersionHeader::from_bytes(&slot_data[..VersionHeader::SIZE])
                            else {
                                continue;
                            };
                            // change 2026-10-24-open-defect-batch-storage-ddl-legacy-evidence
                            // Iteration 001（MTV R1 / ISS24 的 M2）：抑制集合只
                            // 承认「指向者未被回滚」的链接——已回滚
                            // （`create_tx_id == 0`）的指向者不抑制其前驱版本，
                            // 与 `DataScanExecutor::superseder_suppresses` 同源。
                            if vh.create_tx_id() != 0 {
                                if let Some(target) = vh.next_version() {
                                    pointed.insert(target);
                                }
                            }
                            let tuple_ref = overflow::TupleRef::from_slot_tuple(
                                &slot_data[VersionHeader::SIZE..],
                            );
                            page_slots.push((
                                RowId::new(pid.0 as u32, slot.logical_id),
                                vh,
                                tuple_ref,
                            ));
                        }
                        Ok((slotted.header().next_page_id, page_slots))
                    })
                    .await
                    .map_err(|e| {
                        WalError::RedoFailed(format!(
                            "index rebuild scan of '{}' page {:?} failed: {}",
                            table_name, pid, e
                        ))
                    })?;

                // MS37 T5（T5）：扫描类的跳过**报出**（stderr）——不得静默。
                report_recovery_skips(
                    &format!("index rebuild of table '{}'", table_name),
                    &RecoverySkipCount::of(&skips),
                    &skips,
                );

                for (rid, vh, tuple_ref) in page_slots {
                    let tuple_bytes = tuple_ref.resolve(buffer_pool).await.map_err(|e| {
                        WalError::RedoFailed(format!(
                            "index rebuild scan of '{}' row {:?} tuple assembly failed: {}",
                            table_name, rid, e
                        ))
                    })?;
                    let (key, pk_value, ukeys, skeys) =
                        extract_index_keys_with_pk_value(&meta, &extract_specs, &tuple_bytes)
                            .unwrap_or((
                                None,
                                None,
                                vec![None; extract_specs.len()],
                                vec![None; meta.secondary_indexes.len()],
                            ));
                    slots.insert(rid, (vh, key, pk_value, ukeys, skeys));
                }
                page_id = if next_page == 0 {
                    None
                } else {
                    Some(PageId(next_page as u64))
                };
            }

            // 3. 链尾回溯：不被指向的 slot 为链尾，new→old 取首个存活版本
            //    （PK 判重 + 逐唯一列判重，跨链重复显式点名表列；MS21 Iter002
            //    D8：二级索引非唯一——不做跨链判重，重复键多行全建条目）。
            //    MS66（D8/T5）：PK 跨链判重按完整 PK 值（`Value::equals`）——
            //    哈希派生键下两个不同值的碰撞键字节相同，键字节判重会把碰撞
            //    值误判为跨链重复、恢复失败；同值跨链仍是真实重复，保持
            //    `RedoFailed`。INT 主键键值一一对应，判重面与逐字节键判重一致。
            let mut entries: HashMap<Vec<u8>, Vec<(Value, RowId)>> = HashMap::new();
            // MS66 Iter002（T9/D8 同型）：唯一判重按键字节分桶、桶内按完整
            // 键列值 `key_columns_match` 比对——碰撞值都建条目，同值跨链
            // `RedoFailed`（键字节判重会把碰撞值误判为跨链重复）；INT 单列
            // 键值一一对应，判重面与逐字节键判重一致。
            let mut unique_entries: UniqueDuplicateBuckets =
                (0..extract_specs.len()).map(|_| HashMap::new()).collect();
            let mut secondary_entries: Vec<Vec<(Vec<u8>, RowId)>> = (0..new_secondary_indexes
                .len())
                .map(|_| Vec::new())
                .collect();
            for tail_rid in slots.keys().copied().collect::<Vec<_>>() {
                if pointed.contains(&tail_rid) {
                    continue;
                }
                // change 2026-10-24-open-defect-batch-storage-ddl-legacy-evidence
                // Iteration 001（MTV R1 / ISS24 的 M2）：已回滚的版本不是存活
                // 版本——扫描跳过它、它也不抑制其前驱版本 ⇒ 其前驱版本自身即
                // 链尾（由前驱那条链回溯覆盖）。从已回滚版本起回溯会与那条链
                // 重复命中同一存活版本（同一主键被建两次条目）。
                if slots[&tail_rid].0.create_tx_id() == 0 {
                    continue;
                }
                let mut rid = tail_rid;
                loop {
                    let (vh, key, pk_value, ukeys, skeys) = &slots[&rid];
                    if vh.is_deleted() {
                        // change 2026-12-06-committed-tombstone-recovery（D1）：
                        // 墓碑判定与运行期扫描的抑制规则同源——扫描按「删除者
                        // 是否在活跃集合」抑制整条链，重开后没有活跃事务，扫描
                        // 总是隐藏这样的行；索引若给这行建条目，就出现「扫描为
                        // 空、点查有行」与 `Duplicate key`。
                        //
                        // 判据（`creator` = 墓碑的创建者事务号）：
                        // - `creator == 0`：已中止标记（`mark_aborted`），不是已
                        //   提交删除 → 继续回溯；
                        // - `creator ∈ committed_tx_ids`：已提交删除 → 整条链
                        //   不建条目；
                        // - `creator ∈ known_uncommitted_tx_ids`：已知未提交删除
                        //   → 继续回溯（既有未提交删除崩溃语义）；
                        // - 其余：创作者在当前 WAL 里没有任何记录——它的提交记录
                        //   已被 checkpoint 截断，删除发生在位点之前且已提交 →
                        //   已提交删除，整条链不建条目。
                        let creator = vh.create_tx_id();
                        let committed_delete = creator != 0
                            && (committed_tx_ids.contains(&creator)
                                || !known_uncommitted_tx_ids.contains(&creator));
                        if committed_delete {
                            break; // 提交删除：整行不建条目
                        }
                        // 未提交删除 / 已中止标记：继续回溯
                    } else if vh.commit_tx_id().is_some()
                        || committed_tx_ids.contains(&vh.create_tx_id())
                    {
                        // 首个「已提交 ∧ 非墓碑」版本 = 该键的存活版本
                        if let (Some(key), Some(pk_value)) = (key, pk_value) {
                            let per_key = entries.entry(key.clone()).or_default();
                            if per_key
                                .iter()
                                .any(|(stored, _)| stored.equals(pk_value))
                            {
                                return Err(WalError::RedoFailed(format!(
                                    "index rebuild: table '{}' duplicate PK across chains",
                                    table_name
                                )));
                            }
                            per_key.push((pk_value.clone(), rid));
                        }
                        for (j, ukey) in ukeys.iter().enumerate() {
                            if let Some((key_bytes, key_values)) = ukey {
                                let per_key =
                                    unique_entries[j].entry(key_bytes.clone()).or_default();
                                if per_key
                                    .iter()
                                    .any(|(stored, _)| {
                                        crate::executor::key_columns_match(
                                            stored,
                                            key_values,
                                        )
                                    })
                                {
                                    return Err(WalError::RedoFailed(format!(
                                        "index rebuild: table '{}' duplicate value for UNIQUE column '{}' across chains",
                                        table_name, unique_spec_names[j]
                                    )));
                                }
                                per_key.push((key_values.clone(), rid));
                            }
                        }
                        for (j, skey) in skeys.iter().enumerate() {
                            if let Some(skey) = skey {
                                secondary_entries[j].push((skey.clone(), rid));
                            }
                        }
                        break;
                    }
                    // 未提交版本 / 未提交删除：回溯旧版本
                    match vh.next_version() {
                        Some(target) if slots.contains_key(&target) => rid = target,
                        _ => break,
                    }
                }
            }

            // 4. 写入新索引（PK + 唯一 + 二级）→ 整表 swap → 持久化新根
            //    （PK + 逐唯一 + 逐二级）
            for (key, per_key) in &entries {
                for (_pk_value, rid) in per_key {
                    new_index.insert(key, *rid).await.map_err(|e| {
                        WalError::RedoFailed(format!(
                            "index rebuild insert into '{}' failed: {}",
                            table_name, e
                        ))
                    })?;
                }
            }
            for (j, entry) in new_unique_indexes.iter().enumerate() {
                for (key_bytes, per_key) in unique_entries[j].iter() {
                    for (_key_values, rid) in per_key {
                        entry.index.insert(key_bytes, *rid).await.map_err(|e| {
                        WalError::RedoFailed(format!(
                            "index rebuild unique insert into '{}' failed: {}",
                            table_name, e
                        ))
                    })?;
                }
            }
            }
            for (j, sindex_meta) in new_secondary_indexes.iter().enumerate() {
                for (key, rid) in &secondary_entries[j] {
                    sindex_meta.index.insert(key, *rid).await.map_err(|e| {
                        WalError::RedoFailed(format!(
                            "index rebuild secondary insert into '{}' failed: {}",
                            table_name, e
                        ))
                    })?;
                }
            }
            // 槽位标签在换入（move）前快照——根写回按各自登记段路由。
            let unique_slots: Vec<CatalogRootSlot> =
                new_unique_indexes.iter().map(|entry| entry.slot.clone()).collect();
            let unique_roots: Vec<u32> = new_unique_indexes
                .iter()
                .map(|entry| entry.index.root_page_id().0 as u32)
                .collect();
            let secondary_roots: Vec<u32> = new_secondary_indexes
                .iter()
                .map(|m| m.index.root_page_id().0 as u32)
                .collect();
            let (old_index, old_uniques, old_secondaries) = table_manager
                .replace_recovery_indexes(
                    &table_name,
                    new_index.clone(),
                    new_unique_indexes,
                    new_secondary_indexes,
                )
                .await
                .map_err(|e| {
                    WalError::RedoFailed(format!(
                        "index rebuild swap-in for '{}' failed: {}",
                        table_name, e
                    ))
                })?;
            let mut anchors = Vec::new();
            if let Some(page) = table_manager
                .catalog()
                .update_table_root(&table_name, new_index.root_page_id().0 as u32)
                .await
                .map_err(|e| {
                    WalError::RedoFailed(format!(
                        "index rebuild catalog root update for '{}' failed: {}",
                        table_name, e
                    ))
                })?
            {
                anchors.push(page);
            }
            // MS66 Iter002（T9/D5）：根写回按各条目的登记槽位——positional
            // 走 `unique_roots[ordinal]`，扩展条目走扩展节 `[ordinal]`。
            for (j, root) in unique_roots.iter().enumerate() {
                let page = match &unique_slots[j] {
                    CatalogRootSlot::Unique { ordinal, .. } => table_manager
                    .catalog()
                        .update_unique_index_root(&table_name, *ordinal, *root)
                        .await,
                    CatalogRootSlot::UniqueConstraint { ordinal, .. } => table_manager
                        .catalog()
                        .update_unique_constraint_root(&table_name, *ordinal, *root)
                        .await,
                    _ => Ok(None),
                }
                    .map_err(|e| {
                        WalError::RedoFailed(format!(
                            "index rebuild catalog unique root update for '{}' failed: {}",
                            table_name, e
                        ))
                })?;
                if let Some(page) = page {
                    anchors.push(page);
                }
            }
            for (ordinal, root) in secondary_roots.iter().enumerate() {
                if let Some(page) = table_manager
                    .catalog()
                    .update_secondary_index_root(&table_name, ordinal, *root)
                    .await
                    .map_err(|e| {
                        WalError::RedoFailed(format!(
                            "index rebuild catalog secondary root update for '{}' failed: {}",
                            table_name, e
                        ))
                    })?
                {
                    anchors.push(page);
                }
            }

            // 5. 旧树释放（PK + 旧唯一树 + 旧二级树；洞容忍；失败 warn + 泄漏，
            //    先例 drop_table）
            let mut released: Vec<PageId> = Vec::new();
            for page in old_index.collect_all_pages_tolerant().await {
                if let Err(e) = buffer_pool.free_page(page).await {
                    eprintln!(
                        "[recovery] free old index page {:?} of '{}' failed: {}",
                        page, table_name, e
                    );
                } else {
                    released.push(page);
                }
            }
            for old_uindex in &old_uniques {
                for page in old_uindex.index.collect_all_pages_tolerant().await {
                    if let Err(e) = buffer_pool.free_page(page).await {
                        eprintln!(
                            "[recovery] free old unique index page {:?} of '{}' failed: {}",
                            page, table_name, e
                        );
                    } else {
                        released.push(page);
                    }
                }
            }
            for old_sindex in &old_secondaries {
                for page in old_sindex.index.collect_all_pages_tolerant().await {
                    if let Err(e) = buffer_pool.free_page(page).await {
                        eprintln!(
                            "[recovery] free old secondary index page {:?} of '{}' failed: {}",
                            page, table_name, e
                        );
                    } else {
                        released.push(page);
                    }
                }
            }
            // MS35（`free-page-lifecycle` R3）：释放完成标记——本次释放的锚点写
            // = 上面的目录 root 更新（步骤 4），已发出。
            buffer_pool.complete_free_release(&released, &anchors);
        }

        Ok(())
    }

    /// change 2026-12-21-ms69-default-isolation-concurrency Iteration 004（T11/D10）：
    /// 恢复期提交标记回填——对 WAL 已判提交（`committed_tx_ids`，含 Step 1.25
    /// 组决议 promoted 成员）的事务，扫描所有活基表数据页链，把尚未带提交
    /// 编码（`commit_tx_id = None`、creator 为真实事务号、非墓碑）的页槽回填为
    /// `VersionHeader::commit(creator)`（`commit_tx_id = Some(create_tx_id)`，
    /// 保留 `next_version`）。
    ///
    /// 集合为空时直接返回（clean open 零扫描）；未提交/已中止事务不在
    /// `committed_tx_ids` 内，由既有 `mark_uncommitted_aborted` 路径中和；
    /// 墓碑（`DELETED_TX_ID`）跳过不改写。闭包内只读收集，闭包外经既有
    /// `update_version_header_in_data_page` 写回；损坏槽沿用 `RecoverySkip`
    /// 报告，写失败映射 `WalError::RedoFailed` 使打开显式失败。
    async fn backfill_committed_headers(
        committed_tx_ids: &HashSet<u64>,
        buffer_pool: &Arc<BufferPool>,
        table_manager: &Arc<TableManager>,
    ) -> Result<(), WalError> {
        if committed_tx_ids.is_empty() {
            return Ok(());
        }
        let tables = table_manager.catalog().scan_tables().await.map_err(|e| {
            WalError::RedoFailed(format!(
                "commit header backfill catalog scan failed: {}",
                e
            ))
        })?;

        for row in tables {
            // MS21 Iter005 (T5-a/D12): view-definition rows have no TableMeta
            // and no data pages — nothing to backfill.
            if row.kind == CatalogKind::View {
                continue;
            }
            let meta = table_manager
                .get_table(&row.table_name)
                .await
                .map_err(|e| {
                    WalError::RedoFailed(format!(
                        "commit header backfill: table '{}' lookup failed: {}",
                        row.table_name, e
                    ))
                })?;

            let mut page_id = Some(meta.data_page_head);
            while let Some(pid) = page_id {
                // MS37 T5（T5）：扫描类的跳过记录——跳过必须被报出（不得静默）。
                let mut skips: Vec<RecoverySkip> = Vec::new();
                let (next_page, fixes) = buffer_pool
                    .with_page_data(
                        pid,
                        |data| -> crate::storage::Result<(u32, Vec<(u16, VersionHeader)>)> {
                            let slotted = SlottedPageRef::new(data);
                            let mut fixes = Vec::new();
                            if slotted.slot_count_exceeds_capacity() {
                                skips.push(RecoverySkip::Page {
                                    page_id: pid.0,
                                    slot_count: slotted.slot_count(),
                                });
                                return Ok((slotted.header().next_page_id, fixes));
                            }
                            for index in 0..slotted.slot_count() {
                                let Some(slot) = slotted.get_slot(index) else {
                                    continue;
                                };
                                let Some(slot_data) = slotted.get_slot_data_checked(&slot) else {
                                    skips.push(RecoverySkip::Slot {
                                        page_id: pid.0,
                                        slot_index: index,
                                        offset: slot.offset as usize,
                                        length: slot.length as usize,
                                    });
                                    continue;
                                };
                                if slot_data.len() < VersionHeader::SIZE {
                                    continue;
                                }
                                let Some(vh) =
                                    VersionHeader::from_bytes(&slot_data[..VersionHeader::SIZE])
                                else {
                                    continue;
                                };
                                let Some(creator) = vh.committed_backfill_tx_id() else {
                                    continue;
                                };
                                if committed_tx_ids.contains(&creator) {
                                    fixes.push((slot.logical_id, vh.commit(creator)));
                                }
                            }
                            Ok((slotted.header().next_page_id, fixes))
                        },
                    )
                    .await
                    .map_err(|e| {
                        WalError::RedoFailed(format!(
                            "commit header backfill scan of table '{}' page {:?} failed: {}",
                            row.table_name, pid, e
                        ))
                    })?;

                report_recovery_skips(
                    &format!("commit header backfill of table '{}'", row.table_name),
                    &RecoverySkipCount::of(&skips),
                    &skips,
                );

                for (logical_id, fixed) in fixes {
                    let rid = RowId::new(pid.0 as u32, logical_id);
                    update_version_header_in_data_page(buffer_pool, rid, fixed, &[])
                        .await
                        .map_err(|e| {
                            WalError::RedoFailed(format!(
                                "commit header backfill write of {:?} failed: {}",
                                rid, e
                            ))
                        })?;
                }

                page_id = if next_page == 0 {
                    None
                } else {
                    Some(PageId(next_page as u64))
                };
            }
        }

        Ok(())
    }

    /// Mark all uncommitted tuples as aborted so MVCC skips them.
    ///
    /// MS09 Iter000 (I032, D3): iterate every table's data page chain and
    /// neutralize each slot whose creating transaction never committed and
    /// whose header is not committed-encoded (commit id unset, or an
    /// uncommitted delete's tombstone sentinel). Without this, uncommitted
    /// rows that were evicted or flushed to disk before a crash resurrect on
    /// the next open — snapshot-less scans yield any non-deleted slot
    /// regardless of commit state. Runs unconditionally (also when
    /// `redo_count == 0`); with no uncommitted transactions it is a no-op,
    /// keeping the clean-open path unchanged.
    ///
    /// change 2026-12-06-committed-tombstone-recovery（D2）：输入集合是「已知
    /// 未提交」——有 Begin 无 Commit，**或有 Abort 无 Commit**，再减去已提交
    /// 的。有 Abort 记录的事务也在内，因为回滚只在内存里标记墓碑与未提交版本
    /// （`src/transaction/manager.rs`），标记在崩溃前可能没有落盘：落盘的
    /// 墓碑带原事务号，重开后按「删除者不在活跃集合」抑制整条链，已提交的行
    /// 消失。中和后该墓碑带中止标记，扫描不再抑制它，其前驱版本重新可见。
    async fn mark_uncommitted_aborted(
        known_uncommitted_tx_ids: &HashSet<u64>,
        buffer_pool: &Arc<BufferPool>,
        table_manager: &Arc<TableManager>,
    ) -> Result<(), WalError> {
        if known_uncommitted_tx_ids.is_empty() {
            return Ok(());
        }
        let tables = table_manager.catalog().scan_tables().await.map_err(|e| {
            WalError::RedoFailed(format!(
                "mark uncommitted aborted catalog scan failed: {}",
                e
            ))
        })?;

        for row in tables {
            // MS21 Iter005 (T5-a/D12): view-definition rows have no TableMeta
            // and no data pages — nothing to mark.
            if row.kind == CatalogKind::View {
                continue;
            }
            let meta = table_manager
                .get_table(&row.table_name)
                .await
                .map_err(|e| {
                    WalError::RedoFailed(format!(
                        "mark uncommitted aborted: table '{}' lookup failed: {}",
                        row.table_name, e
                    ))
                })?;

            let mut page_id = Some(meta.data_page_head);
            while let Some(pid) = page_id {
                // MS37 T5（T5）：扫描类的**跳过记录**——跳过必须被报出（不得
                // 静默）。记录在页闭包内收集、闭包外报出。
                let mut skips: Vec<RecoverySkip> = Vec::new();
                // Collect the fixes inside the page-lock closure, then apply
                // them through the version-header write path afterwards.
                let (next_page, fixes) = buffer_pool
                    .with_page_data(
                        pid,
                        |data| -> crate::storage::Result<(u32, Vec<(u16, VersionHeader)>)> {
                            let slotted = SlottedPageRef::new(data);
                            let mut fixes = Vec::new();
                            // MS37 T5（T5）：**页级判据前置**——页头声称的
                            // 槽数超出该页的槽目录容量时，取槽的定位算术整数
                            // 下溢 ⇒ 越界切片 panic ⇒ 进程 abort。扫描类跳过
                            // **整页**并报出，其余页继续标记。
                            if slotted.slot_count_exceeds_capacity() {
                                skips.push(RecoverySkip::Page {
                                    page_id: pid.0,
                                    slot_count: slotted.slot_count(),
                                });
                                return Ok((slotted.header().next_page_id, fixes));
                            }
                            for index in 0..slotted.slot_count() {
                                let Some(slot) = slotted.get_slot(index) else {
                                    continue;
                                };
                                // MS37 T5（T5）：**槽级有界读**——负载越界时
                                // 跳过该槽并报出（扫描类），其余槽继续标记。
                                let Some(slot_data) = slotted.get_slot_data_checked(&slot) else {
                                    skips.push(RecoverySkip::Slot {
                                        page_id: pid.0,
                                        slot_index: index,
                                        offset: slot.offset as usize,
                                        length: slot.length as usize,
                                    });
                                    continue;
                                };
                                if slot_data.len() < VersionHeader::SIZE {
                                    continue;
                                }
                                let Some(vh) =
                                    VersionHeader::from_bytes(&slot_data[..VersionHeader::SIZE])
                                else {
                                    continue;
                                };
                                if !known_uncommitted_tx_ids.contains(&vh.create_tx_id()) {
                                    continue;
                                }
                                if vh.commit_tx_id().is_none() || vh.is_deleted() {
                                    fixes.push((slot.logical_id, vh.mark_aborted()));
                                }
                            }
                            Ok((slotted.header().next_page_id, fixes))
                        },
                    )
                    .await
                    .map_err(|e| {
                        WalError::RedoFailed(format!(
                            "mark uncommitted aborted scan of page {:?} failed: {}",
                            pid, e
                        ))
                    })?;

                // MS37 T5（T5）：扫描类的跳过**报出**（stderr）——不得静默。
                report_recovery_skips(
                    &format!("mark uncommitted aborted of table '{}'", row.table_name),
                    &RecoverySkipCount::of(&skips),
                    &skips,
                );

                for (logical_id, fixed) in fixes {
                    let rid = RowId::new(pid.0 as u32, logical_id);
                    update_version_header_in_data_page(buffer_pool, rid, fixed, &[])
                        .await
                        .map_err(|e| {
                            WalError::RedoFailed(format!(
                                "mark uncommitted aborted write of {:?} failed: {}",
                                rid, e
                            ))
                        })?;
                }

                page_id = if next_page == 0 {
                    None
                } else {
                    Some(PageId(next_page as u64))
                };
            }
        }

        Ok(())
    }

    /// 检查是否需要恢复
    pub fn needs_recovery(db_path: &Path) -> Result<bool, WalError> {
        let wal_path = db_path.with_extension("wal");

        if !wal_path.exists() {
            return Ok(false);
        }

        let metadata =
            std::fs::metadata(&wal_path).map_err(|e| WalError::IoError(e.to_string()))?;

        Ok(metadata.len() > 0)
    }

    /// 读取所有 WAL 记录
    pub fn read_wal(db_path: &Path) -> Result<Vec<WalRecord>, WalError> {
        let wal_path = db_path.with_extension("wal");

        if !wal_path.exists() {
            return Ok(Vec::new());
        }

        let mut reader = WalReader::open(&wal_path)?;
        reader.read_all()
    }
}

/// change ms60-cross-file-commit Iteration 001 / Cycle 000（T4）：组决议查询
/// 的加密路径单元测试——`query_group_decision` 直读密封主库 WAL 的三形态
/// （同源密钥可解、异源/缺钥显式失败、干净扫描无决议 `Ok(None)`）与主库
/// WAL 缺失形态。落位于本文件（该处此前无测试模块，Plan 留 Act 定归属）。
#[cfg(all(test, feature = "crypto"))]
mod group_decision_query_tests {
    use super::*;
    use crate::storage::crypto::PageCipher;
    use crate::wal::WalWriter;
    use tempfile::NamedTempFile;

    async fn write_sealed_decision(db_path: &Path, key: [u8; 32], group_id: u64) {
        let cipher = Arc::new(PageCipher::new(key));
        let writer = WalWriter::open_with_cipher(db_path, Some(cipher)).unwrap();
        writer
            .write_batch(vec![(
                0,
                WalRecord::GroupDecision {
                    group_id,
                    verdict: GroupVerdict::Commit,
                    participants: vec![1, 2],
                    timestamp: 9,
                },
            )])
            .await
            .unwrap();
    }

    /// (d) 加密库用打开密钥解封主库 WAL：同源密钥读到决议判定。
    #[tokio::test]
    async fn sealed_primary_decision_readable_with_open_key() {
        let dir = NamedTempFile::new().unwrap();
        let db_path = dir.path().to_path_buf();
        write_sealed_decision(&db_path, [5u8; 32], 7).await;
        let cipher = Arc::new(PageCipher::new([5u8; 32]));
        let verdict =
            RecoveryManager::query_group_decision(db_path.to_str().unwrap(), 7, Some(cipher))
                .await
                .unwrap();
        assert_eq!(verdict, Some(GroupVerdict::Commit));
    }

    /// 密钥不同源（或无密钥）→ 扫描失败向上传播，由调用方归并为点名组 id
    /// 与主库路径的显式失败（A12 失败面，不静默）。
    #[tokio::test]
    async fn sealed_primary_decision_unreadable_with_wrong_or_missing_key() {
        let dir = NamedTempFile::new().unwrap();
        let db_path = dir.path().to_path_buf();
        write_sealed_decision(&db_path, [5u8; 32], 7).await;

        let wrong = Arc::new(PageCipher::new([6u8; 32]));
        assert!(
            RecoveryManager::query_group_decision(db_path.to_str().unwrap(), 7, Some(wrong))
                .await
                .is_err(),
            "wrong key must fail the scan explicitly"
        );
        assert!(
            RecoveryManager::query_group_decision(db_path.to_str().unwrap(), 7, None)
                .await
                .is_err(),
            "missing key on a sealed WAL must fail the scan explicitly"
        );
    }

    /// 干净扫描无本组决议 → `Ok(None)`（中性化分支）；他组决议不误匹配。
    #[tokio::test]
    async fn clean_scan_without_this_group_decision_is_ok_none() {
        let dir = NamedTempFile::new().unwrap();
        let db_path = dir.path().to_path_buf();
        write_sealed_decision(&db_path, [5u8; 32], 99).await;
        let cipher = Arc::new(PageCipher::new([5u8; 32]));
        let verdict =
            RecoveryManager::query_group_decision(db_path.to_str().unwrap(), 7, Some(cipher))
                .await
                .unwrap();
        assert_eq!(verdict, None);
    }

    /// 主库 WAL 文件缺失 → `Err`（IoError 形态，A12 失败面）。
    #[tokio::test]
    async fn missing_primary_wal_is_err() {
        let dir = NamedTempFile::new().unwrap();
        let db_path = dir.path().to_path_buf();
        let verdict =
            RecoveryManager::query_group_decision(db_path.to_str().unwrap(), 7, None).await;
        assert!(matches!(verdict, Err(WalError::IoError(_))));
    }
}
