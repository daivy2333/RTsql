use thiserror::Error;
use tokio::task::JoinError;

use super::RowId;
use crate::transaction::TransactionError;

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("database is locked: {0}")]
    DatabaseLocked(String),

    /// MS68 Iteration 000（design D4）：可串行化冲突——事务的 begin 快照在
    /// 首写前已过期（begin 之后有写者提交），或事务已因冲突毒化。SQLSTATE
    /// 40001（serialization_failure）经 [`StorageError::sqlstate`] 与 pipeline
    /// `storage_error_sqlstate` 单点映射；与 `DatabaseLocked`（排队超时，无
    /// 分类）是不同的失败面。
    #[error("serialization failure: {0}")]
    SerializationFailure(String),

    /// MS26 T1：只读打开的 WAL 未决拒绝（`readonly-open-mode` R2）——
    /// `.wal` 存在非 `Checkpoint` 标记记录，须先以读写模式打开完成恢复。
    #[error("database has pending WAL, open read-write once to recover: {0}")]
    WalPendingRecovery(String),

    #[error("not an RTsql database: {0}")]
    NotADatabase(String),

    #[error("database file was created by a newer version of RTsql ({0})")]
    NewerFileVersion(String),

    #[error("incompatible database header: {0}")]
    IncompatibleHeader(String),

    #[error("invalid key: {0}")]
    InvalidKey(String),

    #[error("Page size mismatch: expected {expected}, got {actual}")]
    PageSizeMismatch { expected: usize, actual: usize },

    #[error("Buffer pool full, no evictable page")]
    BufferPoolFull,

    #[error("Buffer pool miss semaphore closed")]
    SemaphoreClosed,

    #[error("Invalid page id: {0}")]
    InvalidPageId(u64),

    #[error("Invalid capacity: {0}, must be > 0")]
    InvalidCapacity(usize),

    #[error("Task join error: {0}")]
    JoinError(#[from] JoinError),

    #[error("Invalid page type: expected {expected:#x}, got {actual:#x}")]
    InvalidPageType { expected: u8, actual: u8 },

    /// change 2026-10-24-open-defect-batch-storage-ddl-legacy-evidence
    /// Iteration 006（IRBR）：读 / 写路径上的**损坏索引页**——专用变体同时
    /// 点名损坏页号与该索引树的根页号（索引身份）。
    ///
    /// 读 / 写路径**绝不**跳过损坏页所在的子树：跳过一个子树会让确实存在的
    /// 行得到「行不存在」的答案（静默错读）。释放路径的处置方向相反（计数 +
    /// 告警 + 跳过——Iteration 002 已确立），本变体不改变它。
    #[error("corrupted index page {page_id} (index root page {index_root_page_id}): {detail}")]
    CorruptedIndexPage {
        page_id: u64,
        index_root_page_id: u64,
        detail: String,
    },

    /// change 2026-10-25-ms37-defect-ledger-closure Iteration 001（T3）：
    /// 读 / 写路径上的**损坏数据页**——专用变体点名损坏页号与该槽
    /// （`detail` 由取行处组装）。
    ///
    /// 读 / 写路径**绝不**跳过损坏页上的槽：跳过会让确实存在的行得到
    /// 「行不存在」的答案（静默错读）。释放 / 重建 / `rtsql check` 面的处置
    /// 方向不同（页级判据 + 计数 / 告警 / 跳过），本变体不改变它们。
    #[error("corrupted data page {page_id}: {detail}")]
    CorruptedDataPage { page_id: u64, detail: String },

    /// change 2026-10-25-ms37-defect-ledger-closure Iteration 004（T4）：
    /// 读路径上的**损坏目录页**（`__tables` / `__columns` 链）——专用变体
    /// 点名损坏页号与该槽（`detail` 由取行处组装）。
    ///
    /// 目录页损坏 ⇒ **该库 SHALL NOT 打开**：目录是「哪些页仍然存活」的根
    /// 依据，跳过该目录行会让该表静默消失（比打不开更糟）。读路径**绝不**
    /// 跳过损坏的目录行。释放 / 重建 / `rtsql check` 面的处置方向不同（本变体
    /// 不改变它们）。
    #[error("corrupted catalog page {page_id}: {detail}")]
    CorruptedCatalogPage { page_id: u64, detail: String },

    #[error("Duplicate key")]
    DuplicateKey,

    #[error("Key not found")]
    KeyNotFound,

    #[error("key column '{column}' expects {expected}, got {actual}")]
    KeyTypeMismatch {
        column: String,
        expected: String,
        actual: String,
    },

    /// MS66（D7）：键位值不可作键的点名拒绝——当前仅 NaN（D3 规范字节为
    /// `None`）。`column` 点名键列，`reason` 携带拒绝原因。SQLSTATE 面不变
    /// （与 `KeyTypeMismatch` 同为无映射）。
    #[error("invalid key value for column '{column}': {reason}")]
    InvalidKeyValue { column: String, reason: String },

    /// MS24 Iteration 000 (D3/ISS04)：一般写入类型门——非键列写入值变体与
    /// 列声明类型不一致时点名拒绝（列名、期望类型、实际类型）。
    #[error("column '{column}' expects {expected}, got {actual}")]
    ColumnTypeMismatch {
        column: String,
        expected: String,
        actual: String,
    },

    #[error("NOT NULL constraint violation: column '{column}'")]
    NullConstraintViolation { column: String },

    /// MS63（D4）：CHECK 约束违反——`constraint` 点名约束名，`table` 点名
    /// 表名，`detail` 渲染引用列违反值（求值 Err 时为求值失败原因，不静默
    /// 放行）。pipeline `storage_error_sqlstate` 单点映射 SQLSTATE 23514；
    /// 违反行所在语句经既有 DML 事务臂回滚（零副作用）。
    #[error("CHECK constraint '{constraint}' violated for table '{table}': {detail}")]
    CheckViolation {
        table: String,
        constraint: String,
        detail: String,
    },

    /// MS65 Iteration 001（D8/D13）：外键违反——`constraint` 点名约束名，
    /// `table` 点名子表，`detail` 渲染 FK 列违反值（`render_check_violation_
    /// values` 同型）。pipeline `storage_error_sqlstate` 单点映射 SQLSTATE
    /// 23503；违反行所在语句经既有 DML 事务臂回滚（零副作用）。
    #[error("FOREIGN KEY constraint '{constraint}' violated for table '{table}': {detail}")]
    ForeignKeyViolation {
        table: String,
        constraint: String,
        detail: String,
    },

    #[error("invalid {expected} value: '{value}'")]
    InvalidDateTime {
        value: String,
        expected: &'static str,
    },

    #[error("Page full")]
    PageFull,

    #[error("slot not found: {0:?}")]
    SlotNotFound(RowId),

    #[error("table not found: {0}")]
    TableNotFound(String),

    #[error("duplicate table: {0}")]
    DuplicateTable(String),

    #[error("column not found: {0}")]
    ColumnNotFound(String),

    #[error("table already exists: {0}")]
    TableAlreadyExists(String),

    #[error("reserved table name: {0} (cannot be used by user tables)")]
    ReservedTableName(String),

    /// MS65 Iter002 rework（T10-R1/D18）：pending 改名名守卫——名字命中「已
    /// 提交未收敛」改名登记的旧名集合时点名拒绝（checkpoint 截断前该名归属
    /// 未定，同名重建会让恢复收敛 / checkpoint 发布按名解析错改写重建对象）。
    /// 拒绝零副作用；无 SQLSTATE 映射（D13「无映射」行，与 DuplicateTable
    /// 同面）。
    #[error("name '{0}' is awaiting rename convergence; run checkpoint to release it")]
    PendingRenameName(String),

    #[error("constraint violation: {0}")]
    ConstraintViolation(String),

    /// MS61 Iteration 001（T5-c/S23）：AUTOINCREMENT 计数器越过 i64::MAX——
    /// 分配尝试点名拒绝，语句零副作用（分配先于该行任何写入），不回绕为负。
    #[error("AUTOINCREMENT counter overflow for table '{table}'")]
    AutoIncrementOverflow { table: String },

    #[error("invalid column type: {0}")]
    InvalidColumnType(String),

    /// T3（change 2026-10-15-subquery-alias-binding-and-error-prefix）：Display
    /// 不自带类别前缀——单层 `Execution error: ` 由 pipeline 漏斗唯一赋予
    /// （ISS19：与漏斗前缀叠加为双层）。
    #[error("{0}")]
    ExecutionError(String),

    /// MS32 Iteration 003（design D4）：查询内存预算超限——Display 无前缀
    /// 纪律同 `ExecutionError`（单层 `Execution error: ` 由 pipeline 漏斗
    /// 赋予，SQLSTATE 53200 由漏斗/转换臂分类）。
    #[error("query memory limit exceeded (limit {limit} bytes)")]
    QueryMemoryExceeded { limit: u64 },

    #[error("transaction error: {0}")]
    Transaction(#[from] TransactionError),

    #[error("WAL error: {0}")]
    WalError(String),

    /// MS70 Iteration 000（T1）：提交写盘结果未知与本地最终化失败。
    /// SQLSTATE 保持 `None`（MS71 再细化）。
    #[error("commit outcome unknown: tx {tx_id}: {detail}")]
    CommitOutcomeUnknown { tx_id: u64, detail: String },

    #[error("commit persisted but local finalization failed: tx {tx_id}: {detail}")]
    CommittedLocalFinalizationFailed { tx_id: u64, detail: String },

    /// MS70 Iteration 000（T2）：显式 checkpoint/close 遇未决组拒绍（不截断
    /// WAL/位点）。`group_ids` 排序；SQLSTATE 保持 `None`。
    #[error("checkpoint refused: pending transaction groups remain: {group_ids:?}")]
    PendingTransactionGroups { group_ids: Vec<u64> },

    /// MS70 Iteration 000（T2）：`close` 的 checkpoint 与 WAL shutdown 均
    /// 失败时同时点名两阶段原因；单侧失败直接返回该侧错误。
    #[error("close failed: checkpoint failed: {checkpoint}; WAL shutdown failed: {shutdown}")]
    CloseFailed { checkpoint: String, shutdown: String },

    /// MS65 Iteration 001（D13/T7）：依赖对象在位——被引用父表 DROP/TRUNCATE
    /// 与 FK 键列 DROP COLUMN 的点名拒绝（`object` 点名对象——表或
    /// `表.列`，`dependents` 渲染依赖方清单）。pipeline `storage_error_
    /// sqlstate` 单点映射 SQLSTATE 2BP01（dependent_objects_still_exist）。
    #[error("'{object}' is referenced by foreign key constraint(s) of table(s): {dependents}")]
    DependentObjectsExist { object: String, dependents: String },

    #[error("internal error: {0}")]
    Internal(String),
}

pub type Result<T> = std::result::Result<T, StorageError>;

impl From<crate::wal::WalError> for StorageError {
    fn from(e: crate::wal::WalError) -> Self {
        StorageError::WalError(e.to_string())
    }
}

/// 串行化冲突的 SQLSTATE 分类（PG `serialization_failure`）——MS68 design D4
/// 的单点常量。定义在拥有该错误类型的本模块：pipeline 的语句面与提交面需要
/// 同一份取值，而 storage 是 pipeline 的下层，引用方向只能是 pipeline →
/// storage，因此常量落在这一侧，不在多处散写字符串。
pub(crate) const SERIALIZATION_FAILURE_SQLSTATE: &str = "40001";

impl StorageError {
    /// MS68 Iteration 000（design D4）：错误携带的 SQLSTATE 分类——目前只有
    /// 串行化冲突（40001）；其余错误经 pipeline `storage_error_sqlstate` 的
    /// 既有分类面处理，本方法不重复其映射。
    pub fn sqlstate(&self) -> Option<&'static str> {
        match self {
            StorageError::SerializationFailure(_) => Some(SERIALIZATION_FAILURE_SQLSTATE),
            _ => None,
        }
    }
}
