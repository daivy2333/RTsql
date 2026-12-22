//! WAL Record 定义与序列化/反序列化
//!
//! 序列化格式：
//! - [record_type: 1B][record_len: 4B LE][record_data: variable]
//!
//! 记录类型：
//! - Insert: tx_id + table_name + row_id + tuple_data
//! - Update: tx_id + table_name + row_id + old_tuple + new_tuple
//! - Delete: tx_id + table_name + row_id
//! - Commit: tx_id + timestamp
//! - Abort: tx_id
//! - Checkpoint: lsn + timestamp
//! - ColumnNarrowing: tx_id + table_name + removed_column_index + new_column_count
//!   （change 2026-10-25-ms37-defect-ledger-closure Iteration 006 / Cycle 000：
//!   窄化意图的事务作用域记录——随该事务的 `CommitTxn` 同一次持久化落地；
//!   MS63 Iter003（D13）：载荷尾部追加可选存活 CHECK 清单节（仅清单变化时
//!   写出，缺失读 None））
//! - GroupPrepare: group_id + tx_id + primary_path
//! - GroupDecision: group_id + verdict + participants + timestamp
//!   （change ms60-cross-file-commit Iteration 001 / Cycle 000（T3）：组协议
//!   的两阶段记录——新类型**追加**，既有 `0x01`–`0x0A` 的编码与语义零改动）

use crate::storage::catalog::StoredCheck;
use crate::storage::RowId;
use std::fmt;

/// 组决议判定（D7 载荷布局：1 字节，`1` = commit，`2` = abort）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum GroupVerdict {
    Commit = 1,
    Abort = 2,
}

impl GroupVerdict {
    /// 解析判定字节。未知值按版本门槛语义拒绝（`InvalidRecordType`）——
    /// 已知记录类型但未知载荷方言，与类型白名单同一门槛形态：未来版本写入
    /// 的新判定值在旧二进制上显式失败，不静默错读。
    fn from_u8(value: u8) -> Result<Self, WalError> {
        match value {
            1 => Ok(GroupVerdict::Commit),
            2 => Ok(GroupVerdict::Abort),
            _ => Err(WalError::InvalidRecordType(value)),
        }
    }
}

impl fmt::Display for GroupVerdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GroupVerdict::Commit => write!(f, "commit"),
            GroupVerdict::Abort => write!(f, "abort"),
        }
    }
}

/// WAL 记录类型
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum WalRecordType {
    Insert = 0x01,
    Update = 0x02,
    Delete = 0x03,
    Commit = 0x04,
    Abort = 0x05,
    Checkpoint = 0x06,
    BeginTxn = 0x07,
    CommitTxn = 0x08,
    AbortTxn = 0x09,
    /// change 2026-10-25-ms37-defect-ledger-closure Iteration 006 / Cycle 000
    /// （T6）：窄化意图记录——新类型**追加**，既有 `0x01`–`0x09` 的编码与语义
    /// 零改动。
    ColumnNarrowing = 0x0A,
    /// change ms60-cross-file-commit Iteration 001 / Cycle 000（T3）：组准备
    /// 记录——参与者把未决事务登记到主库协调的两阶段协议。新类型**追加**，
    /// 既有 `0x01`–`0x0A` 的编码与语义零改动。
    GroupPrepare = 0x0B,
    /// 组决议记录——协调者落盘的两阶段终局判定。
    GroupDecision = 0x0C,
    /// change ms62-quiesced-backup-and-single-writer-guard Iteration 000 /
    /// Cycle 000（T2）：WAL 身份帧——32B 配对锚（v2 头盐），WAL 空初态与
    /// `rewrite_truncate` 头部写入。新类型**追加**，既有 `0x01`–`0x0C` 的
    /// 编码与语义零改动。恢复/assert 把它与 `Checkpoint` 同视为非事务记录。
    DbIdentity = 0x0D,
    /// change fix-batch-call-arg-and-drop-rewrite Iteration 001 / Cycle 000
    /// （T5 / D3）：窄化意图记录 V2——在 0x0A 之上增加 `dropped_column_name`
    /// 载荷字段。新类型**追加**，既有 `0x01`–`0x0D` 的编码与语义零改动
    /// （0x0A 的编码、解码、语义零改动，既有单元保持全绿）。恢复期据此按
    /// 名发布（部分中间态重跑幂等收敛——D2/D4）。
    ColumnNarrowingV2 = 0x0E,
    /// MS65 Iteration 002（T10/R11）：`ALTER TABLE … RENAME TO` 意图记录——
    /// 六步目录改写序的步骤 1（语句**首个持久动作**，先于步骤 2 任何目录
    /// 改写并等待写盘）。新类型**追加**，既有 `0x01`–`0x0E` 的编码与语义零
    /// 改动（0x0A/0x0E 窄化意图通道行为与字节面零改动）。恢复期按当前
    /// catalog 状态幂等收敛（表行已新名 → 校验性跳过；仍旧名 → 重做改写），
    /// 收敛后旧名与新名恰有一个存在且全语义（S23）；checkpoint 截断前先
    /// 收敛或保留意图（先例同型门控）。
    TableRename = 0x0F,
}

impl TryFrom<u8> for WalRecordType {
    type Error = WalError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0x01 => Ok(WalRecordType::Insert),
            0x02 => Ok(WalRecordType::Update),
            0x03 => Ok(WalRecordType::Delete),
            0x04 => Ok(WalRecordType::Commit),
            0x05 => Ok(WalRecordType::Abort),
            0x06 => Ok(WalRecordType::Checkpoint),
            0x07 => Ok(WalRecordType::BeginTxn),
            0x08 => Ok(WalRecordType::CommitTxn),
            0x09 => Ok(WalRecordType::AbortTxn),
            0x0A => Ok(WalRecordType::ColumnNarrowing),
            0x0B => Ok(WalRecordType::GroupPrepare),
            0x0C => Ok(WalRecordType::GroupDecision),
            0x0D => Ok(WalRecordType::DbIdentity),
            0x0E => Ok(WalRecordType::ColumnNarrowingV2),
            0x0F => Ok(WalRecordType::TableRename),
            _ => Err(WalError::InvalidRecordType(value)),
        }
    }
}

/// WAL 记录
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WalRecord {
    /// 插入记录
    Insert {
        tx_id: u64,
        table_name: String,
        row_id: RowId,
        tuple_data: Vec<u8>,
    },
    /// 更新记录
    Update {
        tx_id: u64,
        table_name: String,
        row_id: RowId,
        old_tuple: Vec<u8>,
        new_tuple: Vec<u8>,
    },
    /// 删除记录
    Delete {
        tx_id: u64,
        table_name: String,
        row_id: RowId,
    },
    /// 事务提交
    Commit { tx_id: u64, timestamp: u64 },
    /// 事务回滚
    Abort { tx_id: u64 },
    /// 检查点
    Checkpoint { lsn: u64, timestamp: u64 },
    /// 事务开始（新格式）
    BeginTxn { tx_id: u64 },
    /// 事务提交（新格式）
    CommitTxn { tx_id: u64, timestamp: u64 },
    /// 事务回滚（新格式）
    AbortTxn { tx_id: u64 },
    /// change 2026-10-25-ms37-defect-ledger-closure Iteration 006 / Cycle 000
    /// （T6）：**窄化意图**——`ALTER TABLE … DROP COLUMN` 的布局窄化意图。
    ///
    /// 事务作用域：与该语句的数据面改写记录、该事务的 `CommitTxn` 在**同一次
    /// 持久化**中落地 ⇒ 不出现「意图已持久但数据面未提交」或「数据面已提交
    /// 但意图不存在」。恢复期据此把**已提交**的窄化发布到目录面。
    ColumnNarrowing {
        tx_id: u64,
        /// 被窄化的表。
        table_name: String,
        /// 被删列的序号（窄化**前**的布局序位）。
        removed_column_index: u32,
        /// 窄化**后**的列数。
        new_column_count: u32,
        /// MS63 Iter003（D13）：DROP 后存活的 CHECK 约束清单——**仅清单
        /// 变化**时 `Some` 并在载荷尾部写出（无 CHECK 表、未删到任何约束的
        /// DROP 为 `None`，字节面与现状逐字节一致，S13）。storage/wal 层按
        /// M21 只持文本，无法在恢复期从表达式文本重算存活清单 ⇒ 必须随
        /// 意图记录携带；`None` 在恢复发布端表示「不触碰目录约束节」。
        surviving_checks: Option<Vec<StoredCheck>>,
    },
    /// change ms60-cross-file-commit Iteration 001 / Cycle 000（T3）：
    /// **组准备**——参与者侧两阶段协议的准备登记。参与者恢复时据此识别
    /// 「已准备未决」的事务并按主库 WAL 决议判定（R4）。
    GroupPrepare {
        tx_id: u64,
        /// 协调者分配的组 id（会话内单调，A13）。
        group_id: u64,
        /// 主库数据库文件路径（决议查询的目标，`with_extension("wal")` 即
        /// 主库 WAL）。
        primary_path: String,
    },
    /// **组决议**——协调者侧两阶段协议的终局判定，落于主库 WAL。主库自身
    /// 恢复不消费它（D8）；参与者恢复按 `group_id` 查询。
    GroupDecision {
        group_id: u64,
        /// 终局判定。
        verdict: GroupVerdict,
        /// 参与者事务 id 清单（信息性——tx id 空间按库独立，参与者匹配只
        /// 按 `group_id`）。
        participants: Vec<u64>,
        /// 决议时间戳（毫秒）。
        timestamp: u64,
    },
    /// change ms62-quiesced-backup-and-single-writer-guard Iteration 000 /
    /// Cycle 000（T2）：**WAL 身份帧**——32B 配对锚（v2 明文/加密库的头盐）。
    ///
    /// 帧格式沿 `[lsn][type][len][body][crc]` 不变，body = 锚的 32 字节原样。
    /// 无数据语义：恢复不重放、不计入事务记录判定；打开期校验「首帧身份
    /// 锚 == 头盐」拒绝外来/孤立 WAL。v1 库不写帧、不校验。
    DbIdentity { pair_id: [u8; 32] },
    /// change fix-batch-call-arg-and-drop-rewrite Iteration 001 / Cycle 000
    /// （T5 / D3）：**窄化意图 V2**——0x0A 之上增加 `dropped_column_name`。
    ///
    /// 事务作用域与 0x0A 相同（与数据面改写记录、`CommitTxn` 同一次持久化
    /// 落地）。载荷 = `tx_id(8)|table(str)|removed_index(4)|new_count(4)|
    /// dropped_column_name(str)|[可选存活 CHECK 尾段（形状同 0x0A）]`。
    /// 恢复期按名发布：部分中间态重跑幂等收敛（D2/D4）；0x0A 记录继续由
    /// v1 fallback 臂承载（D5）。
    ColumnNarrowingV2 {
        tx_id: u64,
        /// 被窄化的表。
        table_name: String,
        /// 被删列的序号（窄化**前**的布局序位）。
        removed_column_index: u32,
        /// 窄化**后**的列数。
        new_column_count: u32,
        /// 被删列名——按名删除/去重/收敛门的判定输入。
        dropped_column_name: String,
        /// MS63 Iter003（D13）同形：DROP 后存活的 CHECK 约束清单——仅清单
        /// 变化时 `Some` 并在载荷尾部写出。
        surviving_checks: Option<Vec<StoredCheck>>,
    },
    /// MS65 Iteration 002（T10/R11）：**表改名意图**——`ALTER TABLE … RENAME
    /// TO` 的六步目录改写序步骤 1。与该语句的 `CommitTxn` 在同一次持久化中
    /// 落地（意图先持久〔`append_and_wait_checked` 等待写盘〕，提交记录随后
    /// 组提交）⇒ 恢复期只有**已提交**的意图发布收敛；提交点未达的意图随
    /// 事务未决/中止自然失效（不发布——目录改写仅存脏页，崩溃后旧名保留
    /// 零半状态）。载荷 = `tx_id(8)|old(str)|new(str)`（0x0E 载荷纪律：
    /// tx_id + 两个字符串，无数据面载荷——纯目录面文本，M19 层向纪律）。
    TableRename {
        tx_id: u64,
        /// 改名前的表名（收敛判定与 redo 名翻译的键）。
        old_name: String,
        /// 改名后的表名（收敛目标）。
        new_name: String,
    },
}

impl WalRecord {
    /// 获取记录类型
    pub fn record_type(&self) -> WalRecordType {
        match self {
            WalRecord::Insert { .. } => WalRecordType::Insert,
            WalRecord::Update { .. } => WalRecordType::Update,
            WalRecord::Delete { .. } => WalRecordType::Delete,
            WalRecord::Commit { .. } => WalRecordType::Commit,
            WalRecord::Abort { .. } => WalRecordType::Abort,
            WalRecord::Checkpoint { .. } => WalRecordType::Checkpoint,
            WalRecord::BeginTxn { .. } => WalRecordType::BeginTxn,
            WalRecord::CommitTxn { .. } => WalRecordType::CommitTxn,
            WalRecord::AbortTxn { .. } => WalRecordType::AbortTxn,
            WalRecord::ColumnNarrowing { .. } => WalRecordType::ColumnNarrowing,
            WalRecord::GroupPrepare { .. } => WalRecordType::GroupPrepare,
            WalRecord::GroupDecision { .. } => WalRecordType::GroupDecision,
            WalRecord::DbIdentity { .. } => WalRecordType::DbIdentity,
            WalRecord::ColumnNarrowingV2 { .. } => WalRecordType::ColumnNarrowingV2,
            WalRecord::TableRename { .. } => WalRecordType::TableRename,
        }
    }

    /// 获取记录关联的事务 ID（Checkpoint 返回 0）
    pub fn tx_id(&self) -> u64 {
        match self {
            WalRecord::Insert { tx_id, .. } => *tx_id,
            WalRecord::Update { tx_id, .. } => *tx_id,
            WalRecord::Delete { tx_id, .. } => *tx_id,
            WalRecord::Commit { tx_id, .. } => *tx_id,
            WalRecord::Abort { tx_id } => *tx_id,
            WalRecord::Checkpoint { .. } => 0,
            WalRecord::BeginTxn { tx_id } => *tx_id,
            WalRecord::CommitTxn { tx_id, .. } => *tx_id,
            WalRecord::AbortTxn { tx_id } => *tx_id,
            WalRecord::ColumnNarrowing { tx_id, .. } => *tx_id,
            WalRecord::ColumnNarrowingV2 { tx_id, .. } => *tx_id,
            WalRecord::TableRename { tx_id, .. } => *tx_id,
            WalRecord::GroupPrepare { tx_id, .. } => *tx_id,
            // 非事务生命周期记录：`Checkpoint` 先例。
            WalRecord::GroupDecision { .. } => 0,
            WalRecord::DbIdentity { .. } => 0,
        }
    }

    /// 序列化记录
    ///
    /// 格式: [type: 1B][len: 4B LE][data: variable]
    pub fn serialize(&self) -> Vec<u8> {
        let mut data = Vec::new();

        // 写入类型
        data.push(self.record_type() as u8);

        // 序列化记录数据（先不写长度，后面计算）
        let record_data = self.serialize_data();

        // 写入长度（4字节 LE）
        data.extend_from_slice(&(record_data.len() as u32).to_le_bytes());

        // 写入记录数据
        data.extend(record_data);

        data
    }

    /// 反序列化记录
    ///
    /// 返回 (记录, 消耗的字节数)
    pub fn deserialize(buf: &[u8]) -> Result<(Self, usize), WalError> {
        // 至少需要 5 字节 (type + len)
        if buf.len() < 5 {
            return Err(WalError::IncompleteRecord);
        }

        // 读取类型
        let record_type = WalRecordType::try_from(buf[0])?;

        // 读取长度
        let len = u32::from_le_bytes([buf[1], buf[2], buf[3], buf[4]]) as usize;

        // 检查缓冲区是否足够
        if buf.len() < 5 + len {
            return Err(WalError::IncompleteRecord);
        }

        // 反序列化记录数据
        let data_buf = &buf[5..5 + len];
        let record = Self::deserialize_data(record_type, data_buf)?;

        Ok((record, 5 + len))
    }

    /// 带 LSN + CRC32 的序列化
    ///
    /// 格式: [lsn: 8B LE][type: 1B][len: 4B LE][body: variable][crc32: 4B LE]
    /// len = body 的长度
    /// crc32 = 对 [lsn + type + len + body] 计算的 CRC32
    pub fn serialize_with_lsn(&self, lsn: u64) -> Vec<u8> {
        let record_data = self.serialize_data();

        // Build the content: [lsn:8B][type:1B][len:4B][body:variable]
        let mut buf = Vec::with_capacity(8 + 1 + 4 + record_data.len() + 4);
        buf.extend_from_slice(&lsn.to_le_bytes());
        buf.push(self.record_type() as u8);
        buf.extend_from_slice(&(record_data.len() as u32).to_le_bytes());
        buf.extend(&record_data);

        // Compute CRC32 over [lsn + type + len + body]
        let crc = crc32fast::hash(&buf);
        buf.extend_from_slice(&crc.to_le_bytes());

        buf
    }

    /// 带 LSN + CRC32 的反序列化
    ///
    /// 返回 (lsn, 记录, 消耗的字节数)
    pub fn deserialize_with_lsn(buf: &[u8]) -> Result<(u64, Self, usize), WalError> {
        // 最少需要 8 (lsn) + 1 (type) + 4 (len) + 4 (crc) = 17 字节
        if buf.len() < 17 {
            return Err(WalError::IncompleteRecord);
        }

        // 读取 LSN
        let lsn = u64::from_le_bytes([
            buf[0], buf[1], buf[2], buf[3], buf[4], buf[5], buf[6], buf[7],
        ]);

        // 读取类型
        let record_type = WalRecordType::try_from(buf[8])?;

        // 读取长度
        let len = u32::from_le_bytes([buf[9], buf[10], buf[11], buf[12]]) as usize;

        // 检查缓冲区是否足够（header 13B + body + crc 4B）
        let total_len = 8 + 1 + 4 + len + 4;
        if buf.len() < total_len {
            return Err(WalError::IncompleteRecord);
        }

        // 验证 CRC32：对 [lsn + type + len + body] 计算
        let content_end = 8 + 1 + 4 + len;
        let expected_crc = crc32fast::hash(&buf[..content_end]);
        let stored_crc = u32::from_le_bytes([
            buf[content_end],
            buf[content_end + 1],
            buf[content_end + 2],
            buf[content_end + 3],
        ]);

        if expected_crc != stored_crc {
            return Err(WalError::ChecksumMismatch);
        }

        // 反序列化记录数据
        let data_buf = &buf[13..13 + len];
        let record = Self::deserialize_data(record_type, data_buf)?;

        Ok((lsn, record, total_len))
    }

    /// 序列化记录数据部分
    fn serialize_data(&self) -> Vec<u8> {
        let mut data = Vec::new();

        match self {
            WalRecord::Insert {
                tx_id,
                table_name,
                row_id,
                tuple_data,
            } => {
                data.extend_from_slice(&tx_id.to_le_bytes());
                serialize_string(&mut data, table_name);
                serialize_row_id(&mut data, row_id);
                data.extend(serialize_bytes(tuple_data));
            }
            WalRecord::Update {
                tx_id,
                table_name,
                row_id,
                old_tuple,
                new_tuple,
            } => {
                data.extend_from_slice(&tx_id.to_le_bytes());
                serialize_string(&mut data, table_name);
                serialize_row_id(&mut data, row_id);
                data.extend(serialize_bytes(old_tuple));
                data.extend(serialize_bytes(new_tuple));
            }
            WalRecord::Delete {
                tx_id,
                table_name,
                row_id,
            } => {
                data.extend_from_slice(&tx_id.to_le_bytes());
                serialize_string(&mut data, table_name);
                serialize_row_id(&mut data, row_id);
            }
            WalRecord::Commit { tx_id, timestamp } => {
                data.extend_from_slice(&tx_id.to_le_bytes());
                data.extend_from_slice(&timestamp.to_le_bytes());
            }
            WalRecord::Abort { tx_id } => {
                data.extend_from_slice(&tx_id.to_le_bytes());
            }
            WalRecord::Checkpoint { lsn, timestamp } => {
                data.extend_from_slice(&lsn.to_le_bytes());
                data.extend_from_slice(&timestamp.to_le_bytes());
            }
            WalRecord::BeginTxn { tx_id } => {
                data.extend_from_slice(&tx_id.to_le_bytes());
            }
            WalRecord::CommitTxn { tx_id, timestamp } => {
                data.extend_from_slice(&tx_id.to_le_bytes());
                data.extend_from_slice(&timestamp.to_le_bytes());
            }
            WalRecord::AbortTxn { tx_id } => {
                data.extend_from_slice(&tx_id.to_le_bytes());
            }
            WalRecord::ColumnNarrowing {
                tx_id,
                table_name,
                removed_column_index,
                new_column_count,
                surviving_checks,
            } => {
                data.extend_from_slice(&tx_id.to_le_bytes());
                serialize_string(&mut data, table_name);
                data.extend_from_slice(&removed_column_index.to_le_bytes());
                data.extend_from_slice(&new_column_count.to_le_bytes());
                // MS63 Iter003（D13）：可选尾段——存活清单节（与 catalog D5
                // 约束节同形：u16 count | count × (u16 name_len | name |
                // u16 expr_len | expr)）。清单未变化（None）不写出。
                if let Some(checks) = surviving_checks {
                    data.extend_from_slice(&(checks.len() as u16).to_le_bytes());
                    for check in checks {
                        serialize_string(&mut data, &check.name);
                        serialize_string(&mut data, &check.expr);
                    }
                }
            }
            WalRecord::GroupPrepare {
                tx_id,
                group_id,
                primary_path,
            } => {
                data.extend_from_slice(&group_id.to_le_bytes());
                data.extend_from_slice(&tx_id.to_le_bytes());
                serialize_string(&mut data, primary_path);
            }
            WalRecord::ColumnNarrowingV2 {
                tx_id,
                table_name,
                removed_column_index,
                new_column_count,
                dropped_column_name,
                surviving_checks,
            } => {
                // 载荷 = tx_id | table | removed_index | new_count |
                // dropped_column_name | [可选存活 CHECK 尾段（形状同 0x0A，
                // MS63 D13：清单未变化 None 不写出）]。
                data.extend_from_slice(&tx_id.to_le_bytes());
                serialize_string(&mut data, table_name);
                data.extend_from_slice(&removed_column_index.to_le_bytes());
                data.extend_from_slice(&new_column_count.to_le_bytes());
                serialize_string(&mut data, dropped_column_name);
                if let Some(checks) = surviving_checks {
                    data.extend_from_slice(&(checks.len() as u16).to_le_bytes());
                    for check in checks {
                        serialize_string(&mut data, &check.name);
                        serialize_string(&mut data, &check.expr);
                    }
                }
            }
            WalRecord::TableRename {
                tx_id,
                old_name,
                new_name,
            } => {
                // 载荷 = tx_id | old(str) | new(str)（0x0E 载荷纪律同型，无
                // 数据面载荷——纯目录面文本）。
                data.extend_from_slice(&tx_id.to_le_bytes());
                serialize_string(&mut data, old_name);
                serialize_string(&mut data, new_name);
            }
            WalRecord::GroupDecision {
                group_id,
                verdict,
                participants,
                timestamp,
            } => {
                data.extend_from_slice(&group_id.to_le_bytes());
                data.push(*verdict as u8);
                data.extend_from_slice(&(participants.len() as u32).to_le_bytes());
                for tx_id in participants {
                    data.extend_from_slice(&tx_id.to_le_bytes());
                }
                data.extend_from_slice(&timestamp.to_le_bytes());
            }
            WalRecord::DbIdentity { pair_id } => {
                data.extend_from_slice(pair_id);
            }
        }

        data
    }

    /// 反序列化记录数据部分
    fn deserialize_data(record_type: WalRecordType, buf: &[u8]) -> Result<Self, WalError> {
        match record_type {
            WalRecordType::Insert => {
                if buf.len() < 8 {
                    return Err(WalError::IncompleteRecord);
                }
                let tx_id = u64::from_le_bytes([
                    buf[0], buf[1], buf[2], buf[3], buf[4], buf[5], buf[6], buf[7],
                ]);
                let (table_name, consumed1) = read_string(&buf[8..])?;
                let offset = 8 + consumed1;
                let row_id = read_row_id(&buf[offset..])?;
                let tuple_data = deserialize_bytes(&buf[offset + 6..])?;
                Ok(WalRecord::Insert {
                    tx_id,
                    table_name,
                    row_id,
                    tuple_data,
                })
            }
            WalRecordType::Update => {
                if buf.len() < 8 {
                    return Err(WalError::IncompleteRecord);
                }
                let tx_id = u64::from_le_bytes([
                    buf[0], buf[1], buf[2], buf[3], buf[4], buf[5], buf[6], buf[7],
                ]);
                let (table_name, consumed1) = read_string(&buf[8..])?;
                let offset = 8 + consumed1;
                let row_id = read_row_id(&buf[offset..])?;
                let (old_tuple, consumed2) = deserialize_bytes_with_len(&buf[offset + 6..])?;
                let new_tuple = deserialize_bytes(&buf[offset + 6 + consumed2..])?;
                Ok(WalRecord::Update {
                    tx_id,
                    table_name,
                    row_id,
                    old_tuple,
                    new_tuple,
                })
            }
            WalRecordType::Delete => {
                if buf.len() < 8 {
                    return Err(WalError::IncompleteRecord);
                }
                let tx_id = u64::from_le_bytes([
                    buf[0], buf[1], buf[2], buf[3], buf[4], buf[5], buf[6], buf[7],
                ]);
                let (table_name, consumed1) = read_string(&buf[8..])?;
                let offset = 8 + consumed1;
                let row_id = read_row_id(&buf[offset..])?;
                Ok(WalRecord::Delete {
                    tx_id,
                    table_name,
                    row_id,
                })
            }
            WalRecordType::Commit => {
                if buf.len() < 16 {
                    return Err(WalError::IncompleteRecord);
                }
                let tx_id = u64::from_le_bytes([
                    buf[0], buf[1], buf[2], buf[3], buf[4], buf[5], buf[6], buf[7],
                ]);
                let timestamp = u64::from_le_bytes([
                    buf[8], buf[9], buf[10], buf[11], buf[12], buf[13], buf[14], buf[15],
                ]);
                Ok(WalRecord::Commit { tx_id, timestamp })
            }
            WalRecordType::Abort => {
                if buf.len() < 8 {
                    return Err(WalError::IncompleteRecord);
                }
                let tx_id = u64::from_le_bytes([
                    buf[0], buf[1], buf[2], buf[3], buf[4], buf[5], buf[6], buf[7],
                ]);
                Ok(WalRecord::Abort { tx_id })
            }
            WalRecordType::Checkpoint => {
                if buf.len() < 16 {
                    return Err(WalError::IncompleteRecord);
                }
                let lsn = u64::from_le_bytes([
                    buf[0], buf[1], buf[2], buf[3], buf[4], buf[5], buf[6], buf[7],
                ]);
                let timestamp = u64::from_le_bytes([
                    buf[8], buf[9], buf[10], buf[11], buf[12], buf[13], buf[14], buf[15],
                ]);
                Ok(WalRecord::Checkpoint { lsn, timestamp })
            }
            WalRecordType::BeginTxn => {
                if buf.len() < 8 {
                    return Err(WalError::IncompleteRecord);
                }
                let tx_id = u64::from_le_bytes([
                    buf[0], buf[1], buf[2], buf[3], buf[4], buf[5], buf[6], buf[7],
                ]);
                Ok(WalRecord::BeginTxn { tx_id })
            }
            WalRecordType::CommitTxn => {
                if buf.len() < 16 {
                    return Err(WalError::IncompleteRecord);
                }
                let tx_id = u64::from_le_bytes([
                    buf[0], buf[1], buf[2], buf[3], buf[4], buf[5], buf[6], buf[7],
                ]);
                let timestamp = u64::from_le_bytes([
                    buf[8], buf[9], buf[10], buf[11], buf[12], buf[13], buf[14], buf[15],
                ]);
                Ok(WalRecord::CommitTxn { tx_id, timestamp })
            }
            WalRecordType::AbortTxn => {
                if buf.len() < 8 {
                    return Err(WalError::IncompleteRecord);
                }
                let tx_id = u64::from_le_bytes([
                    buf[0], buf[1], buf[2], buf[3], buf[4], buf[5], buf[6], buf[7],
                ]);
                Ok(WalRecord::AbortTxn { tx_id })
            }
            WalRecordType::ColumnNarrowing => {
                if buf.len() < 8 {
                    return Err(WalError::IncompleteRecord);
                }
                let tx_id = u64::from_le_bytes([
                    buf[0], buf[1], buf[2], buf[3], buf[4], buf[5], buf[6], buf[7],
                ]);
                let (table_name, consumed1) = read_string(&buf[8..])?;
                let offset = 8 + consumed1;
                if buf.len() < offset + 8 {
                    return Err(WalError::IncompleteRecord);
                }
                let removed_column_index = u32::from_le_bytes([
                    buf[offset],
                    buf[offset + 1],
                    buf[offset + 2],
                    buf[offset + 3],
                ]);
                let new_column_count = u32::from_le_bytes([
                    buf[offset + 4],
                    buf[offset + 5],
                    buf[offset + 6],
                    buf[offset + 7],
                ]);
                // MS63 Iter003（D13）：读毕既有字段后剩余 ≥2 字节才解析存活
                // 清单节；节存在但解析失败按 `IncompleteRecord` 显式失败（帧
                // 有校验和，静默读空会丢存活清单——重开后砖化或静默丢约束）。
                let rest = &buf[offset + 8..];
                let surviving_checks = if rest.len() >= 2 {
                    let count = u16::from_le_bytes([rest[0], rest[1]]) as usize;
                    let mut cursor = 2;
                    let mut checks = Vec::with_capacity(count);
                    for _ in 0..count {
                        let (name, consumed) = read_string(&rest[cursor..])?;
                        cursor += consumed;
                        let (expr, consumed) = read_string(&rest[cursor..])?;
                        cursor += consumed;
                        checks.push(StoredCheck { name, expr });
                    }
                    if cursor != rest.len() {
                        return Err(WalError::IncompleteRecord);
                    }
                    Some(checks)
                } else {
                    None
                };
                Ok(WalRecord::ColumnNarrowing {
                    tx_id,
                    table_name,
                    removed_column_index,
                    new_column_count,
                    surviving_checks,
                })
            }
            WalRecordType::ColumnNarrowingV2 => {
                // body: tx_id(8B) + table(str) + removed_index(4B) +
                // new_count(4B) + dropped_column_name(str) + [CHECK 尾段]。
                // 读毕既有字段后剩余 ≥2 字节才解析存活清单节；节存在但解析
                // 失败按 `IncompleteRecord` 显式失败（与 0x0A 同纪律）。
                if buf.len() < 8 {
                    return Err(WalError::IncompleteRecord);
                }
                let tx_id = u64::from_le_bytes([
                    buf[0], buf[1], buf[2], buf[3], buf[4], buf[5], buf[6], buf[7],
                ]);
                let (table_name, consumed1) = read_string(&buf[8..])?;
                let mut offset = 8 + consumed1;
                if buf.len() < offset + 8 {
                    return Err(WalError::IncompleteRecord);
                }
                let removed_column_index = u32::from_le_bytes([
                    buf[offset],
                    buf[offset + 1],
                    buf[offset + 2],
                    buf[offset + 3],
                ]);
                let new_column_count = u32::from_le_bytes([
                    buf[offset + 4],
                    buf[offset + 5],
                    buf[offset + 6],
                    buf[offset + 7],
                ]);
                offset += 8;
                let (dropped_column_name, consumed2) = read_string(&buf[offset..])?;
                offset += consumed2;
                let rest = &buf[offset..];
                let surviving_checks = if rest.len() >= 2 {
                    let count = u16::from_le_bytes([rest[0], rest[1]]) as usize;
                    let mut cursor = 2;
                    let mut checks = Vec::with_capacity(count);
                    for _ in 0..count {
                        let (name, consumed) = read_string(&rest[cursor..])?;
                        cursor += consumed;
                        let (expr, consumed) = read_string(&rest[cursor..])?;
                        cursor += consumed;
                        checks.push(StoredCheck { name, expr });
                    }
                    if cursor != rest.len() {
                        return Err(WalError::IncompleteRecord);
                    }
                    Some(checks)
                } else {
                    None
                };
                Ok(WalRecord::ColumnNarrowingV2 {
                    tx_id,
                    table_name,
                    removed_column_index,
                    new_column_count,
                    dropped_column_name,
                    surviving_checks,
                })
            }
            WalRecordType::TableRename => {
                // body: tx_id(8B) + old(str) + new(str)（0x0E 载荷纪律同型）。
                if buf.len() < 8 {
                    return Err(WalError::IncompleteRecord);
                }
                let tx_id = u64::from_le_bytes([
                    buf[0], buf[1], buf[2], buf[3], buf[4], buf[5], buf[6], buf[7],
                ]);
                let (old_name, consumed1) = read_string(&buf[8..])?;
                let (new_name, _consumed2) = read_string(&buf[8 + consumed1..])?;
                Ok(WalRecord::TableRename {
                    tx_id,
                    old_name,
                    new_name,
                })
            }
            WalRecordType::GroupPrepare => {
                // body: group_id(8B) + tx_id(8B) + primary_path_len(2B) + path
                if buf.len() < 16 {
                    return Err(WalError::IncompleteRecord);
                }
                let group_id = u64::from_le_bytes([
                    buf[0], buf[1], buf[2], buf[3], buf[4], buf[5], buf[6], buf[7],
                ]);
                let tx_id = u64::from_le_bytes([
                    buf[8], buf[9], buf[10], buf[11], buf[12], buf[13], buf[14], buf[15],
                ]);
                let (primary_path, _consumed) = read_string(&buf[16..])?;
                Ok(WalRecord::GroupPrepare {
                    tx_id,
                    group_id,
                    primary_path,
                })
            }
            WalRecordType::GroupDecision => {
                // body: group_id(8B) + verdict(1B) + count(4B)
                //       + count×tx_id(8B each) + timestamp(8B)
                if buf.len() < 13 {
                    return Err(WalError::IncompleteRecord);
                }
                let group_id = u64::from_le_bytes([
                    buf[0], buf[1], buf[2], buf[3], buf[4], buf[5], buf[6], buf[7],
                ]);
                let verdict = GroupVerdict::from_u8(buf[8])?;
                let count = u32::from_le_bytes([buf[9], buf[10], buf[11], buf[12]]) as usize;
                let participants_end = 13 + count * 8;
                if buf.len() < participants_end + 8 {
                    return Err(WalError::IncompleteRecord);
                }
                let mut participants = Vec::with_capacity(count);
                for index in 0..count {
                    let base = 13 + index * 8;
                    participants.push(u64::from_le_bytes([
                        buf[base],
                        buf[base + 1],
                        buf[base + 2],
                        buf[base + 3],
                        buf[base + 4],
                        buf[base + 5],
                        buf[base + 6],
                        buf[base + 7],
                    ]));
                }
                let timestamp = u64::from_le_bytes([
                    buf[participants_end],
                    buf[participants_end + 1],
                    buf[participants_end + 2],
                    buf[participants_end + 3],
                    buf[participants_end + 4],
                    buf[participants_end + 5],
                    buf[participants_end + 6],
                    buf[participants_end + 7],
                ]);
                Ok(WalRecord::GroupDecision {
                    group_id,
                    verdict,
                    participants,
                    timestamp,
                })
            }
            WalRecordType::DbIdentity => {
                // body: 32B 配对锚原样
                if buf.len() < 32 {
                    return Err(WalError::IncompleteRecord);
                }
                let mut pair_id = [0u8; 32];
                pair_id.copy_from_slice(&buf[..32]);
                Ok(WalRecord::DbIdentity { pair_id })
            }
        }
    }
}

impl fmt::Display for WalRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WalRecord::Insert {
                tx_id,
                table_name,
                row_id,
                tuple_data,
            } => {
                write!(
                    f,
                    "Insert(tx={}, table={}, row={}, data_len={})",
                    tx_id,
                    table_name,
                    row_id,
                    tuple_data.len()
                )
            }
            WalRecord::Update {
                tx_id,
                table_name,
                row_id,
                old_tuple,
                new_tuple,
            } => {
                write!(
                    f,
                    "Update(tx={}, table={}, row={}, old_len={}, new_len={})",
                    tx_id,
                    table_name,
                    row_id,
                    old_tuple.len(),
                    new_tuple.len()
                )
            }
            WalRecord::Delete {
                tx_id,
                table_name,
                row_id,
            } => {
                write!(
                    f,
                    "Delete(tx={}, table={}, row={})",
                    tx_id, table_name, row_id
                )
            }
            WalRecord::Commit { tx_id, timestamp } => {
                write!(f, "Commit(tx={}, ts={})", tx_id, timestamp)
            }
            WalRecord::Abort { tx_id } => {
                write!(f, "Abort(tx={})", tx_id)
            }
            WalRecord::Checkpoint { lsn, timestamp } => {
                write!(f, "Checkpoint(lsn={}, ts={})", lsn, timestamp)
            }
            WalRecord::BeginTxn { tx_id } => {
                write!(f, "BeginTxn(tx={})", tx_id)
            }
            WalRecord::CommitTxn { tx_id, timestamp } => {
                write!(f, "CommitTxn(tx={}, ts={})", tx_id, timestamp)
            }
            WalRecord::AbortTxn { tx_id } => {
                write!(f, "AbortTxn(tx={})", tx_id)
            }
            WalRecord::ColumnNarrowing {
                tx_id,
                table_name,
                removed_column_index,
                new_column_count,
                surviving_checks,
            } => {
                write!(
                    f,
                    "ColumnNarrowing(tx={}, table={}, removed_index={}, new_count={}",
                    tx_id, table_name, removed_column_index, new_column_count
                )?;
                // MS63 Iter003（D13）：存活清单节存在时补充计数；None 保持
                // 既有 Display 形态逐字节不变。
                if let Some(checks) = surviving_checks {
                    write!(f, ", surviving_checks={}", checks.len())?;
                }
                write!(f, ")")
            }
            WalRecord::ColumnNarrowingV2 {
                tx_id,
                table_name,
                removed_column_index,
                new_column_count,
                dropped_column_name,
                surviving_checks,
            } => {
                write!(
                    f,
                    "ColumnNarrowingV2(tx={}, table={}, removed_index={}, new_count={}, dropped_column={}",
                    tx_id, table_name, removed_column_index, new_column_count, dropped_column_name
                )?;
                if let Some(checks) = surviving_checks {
                    write!(f, ", surviving_checks={}", checks.len())?;
                }
                write!(f, ")")
            }
            WalRecord::GroupPrepare {
                tx_id,
                group_id,
                primary_path,
            } => {
                write!(
                    f,
                    "GroupPrepare(tx={}, group={}, primary={})",
                    tx_id, group_id, primary_path
                )
            }
            WalRecord::GroupDecision {
                group_id,
                verdict,
                participants,
                timestamp,
            } => {
                write!(
                    f,
                    "GroupDecision(group={}, verdict={}, participants={:?}, ts={})",
                    group_id, verdict, participants, timestamp
                )
            }
            WalRecord::TableRename {
                tx_id,
                old_name,
                new_name,
            } => {
                write!(
                    f,
                    "TableRename(tx={}, old={}, new={})",
                    tx_id, old_name, new_name
                )
            }
            WalRecord::DbIdentity { .. } => {
                write!(f, "DbIdentity(pair_id=<32B>)")
            }
        }
    }
}

/// WAL 错误类型
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WalError {
    /// 记录不完整
    IncompleteRecord,
    /// 无效的记录类型
    InvalidRecordType(u8),
    /// 无效的 UTF-8 字符串
    InvalidUtf8,
    /// IO 错误
    IoError(String),
    /// CRC32 校验不匹配
    ChecksumMismatch,
    /// 密封帧认证失败（GCM 失败，或带 LSN 内层与信封 LSN 不一致）
    AuthFailed,
    /// 写盘结果未知：写入/同步失败且回滚到批前偏移也无法证明批字节未持久
    /// （MS70 Iteration 000 T1 / ISS90）。调用方不得据此中止事务或截断 WAL，
    /// 重开由恢复按 WAL 记录判定。
    WriteOutcomeUnknown(String),
    /// Redo 阶段失败（上下文含表名或 tx_id；K05 显式化，不再静默吞错）
    RedoFailed(String),
    /// 组决议不可判定（change ms60-cross-file-commit Iteration 001 / Cycle
    /// 000（T4），R4/A12）：主库 WAL 缺失、读取 I/O 错误、帧损坏或密封认证
    /// 失败——参与者打开显式失败，点名组 id 与主库路径，不静默单边判定。
    GroupDecisionUnavailable {
        group_id: u64,
        primary_path: String,
        reason: String,
    },
}

impl std::fmt::Display for WalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WalError::IncompleteRecord => write!(f, "Incomplete WAL record"),
            WalError::InvalidRecordType(t) => write!(f, "Invalid WAL record type: 0x{:02X}", t),
            WalError::InvalidUtf8 => write!(f, "Invalid UTF-8 string in WAL record"),
            WalError::IoError(msg) => write!(f, "WAL IO error: {}", msg),
            WalError::ChecksumMismatch => write!(f, "WAL record CRC32 checksum mismatch"),
            WalError::AuthFailed => write!(f, "authentication failed"),
            WalError::WriteOutcomeUnknown(msg) => {
                write!(f, "WAL write outcome unknown: {}", msg)
            }
            WalError::RedoFailed(msg) => write!(f, "WAL redo failed: {}", msg),
            WalError::GroupDecisionUnavailable {
                group_id,
                primary_path,
                reason,
            } => write!(
                f,
                "group {group_id} decision unavailable (primary WAL: {primary_path}): {reason}"
            ),
        }
    }
}

impl std::error::Error for WalError {}

/// 密封 WAL 帧魔数。不是 [`WalRecordType`]，明文解析不会把它当成记录类型。
#[cfg(feature = "crypto")]
pub(crate) const SEALED_FRAME_MAGIC: u8 = 0xE1;

/// 密封帧比内层明文多出的字节：magic(1) + lsn(8) + nonce(12) + body_len(4) + tag(16)。
#[cfg(feature = "crypto")]
pub(crate) const SEALED_FRAME_OVERHEAD: u64 = 41;

/// 密封帧 AAD：`rtsql.wal.frame.v1` 后面接信封 LSN 的 8 字节小端。
#[cfg(feature = "crypto")]
pub(crate) fn wal_frame_aad(lsn: u64) -> Vec<u8> {
    let mut aad = Vec::with_capacity(18 + 8);
    aad.extend_from_slice(b"rtsql.wal.frame.v1");
    aad.extend_from_slice(&lsn.to_le_bytes());
    aad
}

// ============================================================================
// Helper functions for serialization
// ============================================================================

/// 序列化字节数组（带长度前缀）
///
/// 格式: [len: 4B LE][data: variable]
fn serialize_bytes(data: &[u8]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(4 + data.len());
    buf.extend_from_slice(&(data.len() as u32).to_le_bytes());
    buf.extend_from_slice(data);
    buf
}

/// 反序列化字节数组
fn deserialize_bytes(buf: &[u8]) -> Result<Vec<u8>, WalError> {
    if buf.len() < 4 {
        return Err(WalError::IncompleteRecord);
    }
    let len = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
    if buf.len() < 4 + len {
        return Err(WalError::IncompleteRecord);
    }
    Ok(buf[4..4 + len].to_vec())
}

/// 反序列化字节数组，返回数据 + 消耗的字节数
fn deserialize_bytes_with_len(buf: &[u8]) -> Result<(Vec<u8>, usize), WalError> {
    if buf.len() < 4 {
        return Err(WalError::IncompleteRecord);
    }
    let len = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
    if buf.len() < 4 + len {
        return Err(WalError::IncompleteRecord);
    }
    Ok((buf[4..4 + len].to_vec(), 4 + len))
}

/// 序列化字符串
///
/// 格式: [len: 2B LE][UTF-8 bytes]
pub fn serialize_string(buf: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    buf.extend_from_slice(&(bytes.len() as u16).to_le_bytes());
    buf.extend_from_slice(bytes);
}

/// 读取字符串，返回 (字符串, 消耗的字节数)
pub fn read_string(buf: &[u8]) -> Result<(String, usize), WalError> {
    if buf.len() < 2 {
        return Err(WalError::IncompleteRecord);
    }
    let len = u16::from_le_bytes([buf[0], buf[1]]) as usize;
    if buf.len() < 2 + len {
        return Err(WalError::IncompleteRecord);
    }
    let s = std::str::from_utf8(&buf[2..2 + len]).map_err(|_| WalError::InvalidUtf8)?;
    Ok((s.to_string(), 2 + len))
}

/// 序列化 RowId
///
/// 格式: [page_id: 4B LE][slot_id: 2B LE]
pub fn serialize_row_id(buf: &mut Vec<u8>, row_id: &RowId) {
    buf.extend_from_slice(&row_id.page_id.to_le_bytes());
    buf.extend_from_slice(&row_id.slot_id.to_le_bytes());
}

/// 读取 RowId
pub fn read_row_id(buf: &[u8]) -> Result<RowId, WalError> {
    if buf.len() < 6 {
        return Err(WalError::IncompleteRecord);
    }
    let page_id = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
    let slot_id = u16::from_le_bytes([buf[4], buf[5]]);
    Ok(RowId::new(page_id, slot_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_record_type_conversion() {
        assert_eq!(
            WalRecordType::try_from(0x01).unwrap(),
            WalRecordType::Insert
        );
        assert_eq!(
            WalRecordType::try_from(0x06).unwrap(),
            WalRecordType::Checkpoint
        );
        assert!(WalRecordType::try_from(0xFF).is_err());
    }

    #[test]
    fn test_delete_record() {
        let record = WalRecord::Delete {
            tx_id: 123,
            table_name: "users".to_string(),
            row_id: RowId::new(2, 3),
        };
        let serialized = record.serialize();
        let (deserialized, consumed) = WalRecord::deserialize(&serialized).unwrap();
        assert_eq!(consumed, serialized.len());
        assert_eq!(record, deserialized);
    }

    #[test]
    fn test_abort_record() {
        let record = WalRecord::Abort { tx_id: 999 };
        let serialized = record.serialize();
        let (deserialized, consumed) = WalRecord::deserialize(&serialized).unwrap();
        assert_eq!(consumed, serialized.len());
        assert_eq!(record, deserialized);
    }

    #[test]
    fn test_commit_record() {
        let record = WalRecord::Commit {
            tx_id: 12345,
            timestamp: 67890,
        };
        let serialized = record.serialize();
        let (deserialized, consumed) = WalRecord::deserialize(&serialized).unwrap();
        assert_eq!(consumed, serialized.len());
        assert_eq!(record, deserialized);
    }

    #[test]
    fn test_checkpoint_record() {
        let record = WalRecord::Checkpoint {
            lsn: 100,
            timestamp: 200,
        };
        let serialized = record.serialize();
        let (deserialized, consumed) = WalRecord::deserialize(&serialized).unwrap();
        assert_eq!(consumed, serialized.len());
        assert_eq!(record, deserialized);
    }

    // change ms60-cross-file-commit Iteration 001 / Cycle 000（T3）：组协议
    // 记录的字节级 RED 用例——按 D7 细化布局手工拼帧（不引用新变体名即编
    // 译成立）：`deserialize_with_lsn` 成功、类型字节/tx_id 符合预期、重序
    // 列化与原帧逐字节相等。

    #[test]
    fn group_prepare_frame_bytes_roundtrip() {
        // body: group_id(8B LE) + tx_id(8B LE) + primary_path_len(2B LE) + path
        let mut body = Vec::new();
        body.extend_from_slice(&7u64.to_le_bytes());
        body.extend_from_slice(&42u64.to_le_bytes());
        body.extend_from_slice(&4u16.to_le_bytes());
        body.extend_from_slice(b"m.db");

        // 帧: [lsn 8B LE][type 1B][len 4B LE][body][crc32 4B LE]
        let lsn: u64 = 0x0B_0A_09_08_07_06_05_04;
        let mut frame = Vec::new();
        frame.extend_from_slice(&lsn.to_le_bytes());
        frame.push(0x0B);
        frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
        frame.extend_from_slice(&body);
        frame.extend_from_slice(&crc32fast::hash(&frame).to_le_bytes());

        let (got_lsn, record, consumed) = WalRecord::deserialize_with_lsn(&frame).unwrap();
        assert_eq!(got_lsn, lsn);
        assert_eq!(consumed, frame.len());
        assert_eq!(record.record_type() as u8, 0x0B);
        assert_eq!(record.tx_id(), 42);
        // 重序列化与原帧逐字节相等（D7 布局的字节级见证）
        assert_eq!(record.serialize_with_lsn(lsn), frame);
    }

    #[test]
    fn group_decision_frame_bytes_roundtrip() {
        // body: group_id(8B LE) + verdict(1B) + count(4B LE)
        //       + count×tx_id(8B LE each) + timestamp(8B LE)
        let mut body = Vec::new();
        body.extend_from_slice(&7u64.to_le_bytes());
        body.push(1); // verdict = commit
        body.extend_from_slice(&2u32.to_le_bytes());
        body.extend_from_slice(&42u64.to_le_bytes());
        body.extend_from_slice(&43u64.to_le_bytes());
        body.extend_from_slice(&999u64.to_le_bytes());

        let lsn: u64 = 0x0C_0B_0A_09_08_07_06_05;
        let mut frame = Vec::new();
        frame.extend_from_slice(&lsn.to_le_bytes());
        frame.push(0x0C);
        frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
        frame.extend_from_slice(&body);
        frame.extend_from_slice(&crc32fast::hash(&frame).to_le_bytes());

        let (got_lsn, record, consumed) = WalRecord::deserialize_with_lsn(&frame).unwrap();
        assert_eq!(got_lsn, lsn);
        assert_eq!(consumed, frame.len());
        assert_eq!(record.record_type() as u8, 0x0C);
        // 非事务生命周期记录：`Checkpoint` 先例，`tx_id()` 返回 0
        assert_eq!(record.tx_id(), 0);
        assert_eq!(record.serialize_with_lsn(lsn), frame);
    }

    // 变体级 roundtrip（构造枚举值比对）——随实现同批补入。

    #[test]
    fn test_group_record_type_slots() {
        assert_eq!(
            WalRecordType::try_from(0x0B).unwrap(),
            WalRecordType::GroupPrepare
        );
        assert_eq!(
            WalRecordType::try_from(0x0C).unwrap(),
            WalRecordType::GroupDecision
        );
        // 版本门槛语义：0x10+ 仍显式拒绝（0x0D 自 MS62 T2 起为 DbIdentity；
        // 0x0E 自 fix-batch-call-arg-and-drop-rewrite Iter001 起为
        // ColumnNarrowingV2；0x0F 自 MS65 Iter002 T10 起为 TableRename——
        // 追加纪律逐次抬门）。
        assert_eq!(
            WalRecordType::try_from(0x0E).unwrap(),
            WalRecordType::ColumnNarrowingV2
        );
        assert_eq!(
            WalRecordType::try_from(0x0F).unwrap(),
            WalRecordType::TableRename
        );
        assert!(WalRecordType::try_from(0x10).is_err());
    }

    /// change ms62-quiesced-backup-and-single-writer-guard Iteration 000 /
    /// Cycle 000（T2）：身份帧字节级 roundtrip——按帧格式手工拼帧（不引用
    /// 新变体名也可独立见证布局）：`[lsn 0][0x0D][len 32][锚 32B][crc]`。
    #[test]
    fn db_identity_frame_bytes_roundtrip() {
        // body: 32B 配对锚原样
        let mut body = [0u8; 32];
        for (i, byte) in body.iter_mut().enumerate() {
            *byte = (i as u8) ^ 0x5A;
        }

        let lsn: u64 = 0;
        let mut frame = Vec::new();
        frame.extend_from_slice(&lsn.to_le_bytes());
        frame.push(0x0D);
        frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
        frame.extend_from_slice(&body);
        frame.extend_from_slice(&crc32fast::hash(&frame).to_le_bytes());

        let (got_lsn, record, consumed) = WalRecord::deserialize_with_lsn(&frame).unwrap();
        assert_eq!(got_lsn, lsn);
        assert_eq!(consumed, frame.len());
        assert_eq!(record.record_type() as u8, 0x0D);
        // 非事务生命周期记录：`Checkpoint` 先例，`tx_id()` 返回 0
        assert_eq!(record.tx_id(), 0);
        assert_eq!(record, WalRecord::DbIdentity { pair_id: body });
        // 重序列化与原帧逐字节相等
        assert_eq!(record.serialize_with_lsn(lsn), frame);
    }

    #[test]
    fn test_group_prepare_variant_roundtrip() {
        let record = WalRecord::GroupPrepare {
            tx_id: 42,
            group_id: 7,
            primary_path: "/tmp/primary.db".to_string(),
        };
        let serialized = record.serialize();
        let (deserialized, consumed) = WalRecord::deserialize(&serialized).unwrap();
        assert_eq!(consumed, serialized.len());
        assert_eq!(record, deserialized);

        let (lsn, with_lsn, used) =
            WalRecord::deserialize_with_lsn(&record.serialize_with_lsn(77)).unwrap();
        assert_eq!(lsn, 77);
        assert_eq!(used, record.serialize_with_lsn(77).len());
        assert_eq!(with_lsn, record);
    }

    /// MS65 Iter002（T10/R11）：TableRename（0x0F）变体级 roundtrip——载荷
    /// `tx_id(8)|old(str)|new(str)`，普通与带 LSN 帧双形态。
    #[test]
    fn test_table_rename_variant_roundtrip() {
        let record = WalRecord::TableRename {
            tx_id: 42,
            old_name: "t".to_string(),
            new_name: "t2".to_string(),
        };
        assert_eq!(record.record_type() as u8, 0x0F);
        assert_eq!(record.tx_id(), 42);

        let serialized = record.serialize();
        let (deserialized, consumed) = WalRecord::deserialize(&serialized).unwrap();
        assert_eq!(consumed, serialized.len());
        assert_eq!(record, deserialized);

        let (lsn, with_lsn, used) =
            WalRecord::deserialize_with_lsn(&record.serialize_with_lsn(77)).unwrap();
        assert_eq!(lsn, 77);
        assert_eq!(used, record.serialize_with_lsn(77).len());
        assert_eq!(with_lsn, record);
    }

    #[test]
    fn test_group_decision_variant_roundtrip() {
        let record = WalRecord::GroupDecision {
            group_id: 7,
            verdict: GroupVerdict::Commit,
            participants: vec![42, 43, 44],
            timestamp: 1234,
        };
        let serialized = record.serialize();
        let (deserialized, consumed) = WalRecord::deserialize(&serialized).unwrap();
        assert_eq!(consumed, serialized.len());
        assert_eq!(record, deserialized);
        assert_eq!(record.tx_id(), 0);

        let abort = WalRecord::GroupDecision {
            group_id: 9,
            verdict: GroupVerdict::Abort,
            participants: vec![1],
            timestamp: 2,
        };
        let (lsn, with_lsn, _) =
            WalRecord::deserialize_with_lsn(&abort.serialize_with_lsn(5)).unwrap();
        assert_eq!(lsn, 5);
        assert_eq!(with_lsn, abort);

        // 载荷方言版本门槛：未知判定字节显式拒绝。
        let mut body = Vec::new();
        body.extend_from_slice(&7u64.to_le_bytes());
        body.push(3);
        body.extend_from_slice(&0u32.to_le_bytes());
        body.extend_from_slice(&0u64.to_le_bytes());
        let mut frame = Vec::new();
        frame.extend_from_slice(&5u64.to_le_bytes());
        frame.push(0x0C);
        frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
        frame.extend_from_slice(&body);
        frame.extend_from_slice(&crc32fast::hash(&frame).to_le_bytes());
        assert_eq!(
            WalRecord::deserialize_with_lsn(&frame).unwrap_err(),
            WalError::InvalidRecordType(3)
        );
    }
}
