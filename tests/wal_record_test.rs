//! WAL Record 序列化/反序列化测试
//!
//! 测试覆盖：
//! - Insert/Update/Delete/Commit/Abort/Checkpoint 6种记录类型
//! - 序列化格式正确性
//! - 反序列化边界检查
//! - 错误处理

use rtsql::wal::{WalError, WalRecord};

#[test]
fn test_insert_record_serialize_deserialize() {
    // Insert { tx_id: u64, table_name: String, row_id: RowId, tuple_data: Vec<u8> }
    let record = WalRecord::Insert {
        tx_id: 123,
        table_name: "users".to_string(),
        row_id: rtsql::storage::RowId::new(1, 2),
        tuple_data: vec![1, 2, 3, 4, 5],
    };

    let serialized = record.serialize();
    let (deserialized, consumed) = WalRecord::deserialize(&serialized).unwrap();

    assert_eq!(consumed, serialized.len());
    assert_eq!(record, deserialized);
}

#[test]
fn test_update_record_serialize_deserialize() {
    // Update { tx_id: u64, table_name: String, row_id: RowId, old_tuple: Vec<u8>, new_tuple: Vec<u8> }
    let record = WalRecord::Update {
        tx_id: 456,
        table_name: "products".to_string(),
        row_id: rtsql::storage::RowId::new(5, 10),
        old_tuple: vec![1, 2, 3],
        new_tuple: vec![4, 5, 6, 7],
    };

    let serialized = record.serialize();
    let (deserialized, consumed) = WalRecord::deserialize(&serialized).unwrap();

    assert_eq!(consumed, serialized.len());
    assert_eq!(record, deserialized);
}

#[test]
fn test_delete_record_serialize_deserialize() {
    // Delete { tx_id: u64, table_name: String, row_id: RowId }
    let record = WalRecord::Delete {
        tx_id: 789,
        table_name: "orders".to_string(),
        row_id: rtsql::storage::RowId::new(100, 200),
    };

    let serialized = record.serialize();
    let (deserialized, consumed) = WalRecord::deserialize(&serialized).unwrap();

    assert_eq!(consumed, serialized.len());
    assert_eq!(record, deserialized);
}

#[test]
fn test_commit_record_serialize_deserialize() {
    // Commit { tx_id: u64, timestamp: u64 }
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
fn test_abort_record_serialize_deserialize() {
    // Abort { tx_id: u64 }
    let record = WalRecord::Abort { tx_id: 999 };

    let serialized = record.serialize();
    let (deserialized, consumed) = WalRecord::deserialize(&serialized).unwrap();

    assert_eq!(consumed, serialized.len());
    assert_eq!(record, deserialized);
}

#[test]
fn test_checkpoint_record_serialize_deserialize() {
    // Checkpoint { lsn: u64, timestamp: u64 }
    let record = WalRecord::Checkpoint {
        lsn: 100,
        timestamp: 200,
    };

    let serialized = record.serialize();
    let (deserialized, consumed) = WalRecord::deserialize(&serialized).unwrap();

    assert_eq!(consumed, serialized.len());
    assert_eq!(record, deserialized);
}

#[test]
fn test_incomplete_record_error() {
    // Test deserializing incomplete buffer
    let record = WalRecord::Commit {
        tx_id: 123,
        timestamp: 456,
    };
    let serialized = record.serialize();

    // Truncate buffer to make it incomplete
    let incomplete = &serialized[..5];
    let result = WalRecord::deserialize(incomplete);

    assert!(result.is_err());
}

#[test]
fn test_invalid_record_type_error() {
    // Test deserializing with invalid record type
    let buf = vec![0xFF, 0, 0, 0, 0]; // Invalid type 0xFF
    let result = WalRecord::deserialize(&buf);

    assert!(result.is_err());
}

#[test]
fn test_begin_txn_roundtrip() {
    let record = WalRecord::BeginTxn { tx_id: 42 };
    let serialized = record.serialize();
    let (deserialized, consumed) = WalRecord::deserialize(&serialized).unwrap();
    assert_eq!(consumed, serialized.len());
    assert_eq!(record, deserialized);
}

#[test]
fn test_commit_txn_roundtrip() {
    let record = WalRecord::CommitTxn {
        tx_id: 100,
        timestamp: 99999,
    };
    let serialized = record.serialize();
    let (deserialized, consumed) = WalRecord::deserialize(&serialized).unwrap();
    assert_eq!(consumed, serialized.len());
    assert_eq!(record, deserialized);
}

#[test]
fn test_abort_txn_roundtrip() {
    let record = WalRecord::AbortTxn { tx_id: 77 };
    let serialized = record.serialize();
    let (deserialized, consumed) = WalRecord::deserialize(&serialized).unwrap();
    assert_eq!(consumed, serialized.len());
    assert_eq!(record, deserialized);
}

#[test]
fn test_lsn_crc_roundtrip() {
    let record = WalRecord::Insert {
        tx_id: 55,
        table_name: "test_table".to_string(),
        row_id: rtsql::storage::RowId::new(3, 7),
        tuple_data: vec![10, 20, 30],
    };
    let lsn: u64 = 12345;
    let serialized = record.serialize_with_lsn(lsn);
    let (deserialized_lsn, deserialized_record, consumed) =
        WalRecord::deserialize_with_lsn(&serialized).unwrap();
    assert_eq!(lsn, deserialized_lsn);
    assert_eq!(record, deserialized_record);
    assert_eq!(consumed, serialized.len());
}

#[test]
fn test_crc_mismatch_detected() {
    let record = WalRecord::CommitTxn {
        tx_id: 1,
        timestamp: 2,
    };
    let lsn: u64 = 100;
    let mut serialized = record.serialize_with_lsn(lsn);

    // Tamper with a byte in the body area (after header, before CRC)
    // Format: [lsn:8B][type:1B][len:4B][body:variable][crc:4B]
    // Tamper the first body byte
    let body_start = 8 + 1 + 4; // lsn + type + len
    if serialized.len() > body_start + 4 {
        serialized[body_start] ^= 0xFF;
    }

    let result = WalRecord::deserialize_with_lsn(&serialized);
    assert!(matches!(result, Err(WalError::ChecksumMismatch)));
}

#[test]
fn test_tx_id_method() {
    let insert = WalRecord::Insert {
        tx_id: 10,
        table_name: "t".to_string(),
        row_id: rtsql::storage::RowId::new(1, 1),
        tuple_data: vec![],
    };
    assert_eq!(insert.tx_id(), 10);

    let begin = WalRecord::BeginTxn { tx_id: 20 };
    assert_eq!(begin.tx_id(), 20);

    let commit_txn = WalRecord::CommitTxn {
        tx_id: 30,
        timestamp: 0,
    };
    assert_eq!(commit_txn.tx_id(), 30);

    let abort_txn = WalRecord::AbortTxn { tx_id: 40 };
    assert_eq!(abort_txn.tx_id(), 40);

    let checkpoint = WalRecord::Checkpoint {
        lsn: 0,
        timestamp: 0,
    };
    assert_eq!(checkpoint.tx_id(), 0);
}

// ===========================================================================
// MS63 Iter003（T9 / D13）：ColumnNarrowing 载荷可选存活清单节
// ===========================================================================

use rtsql::storage::catalog::StoredCheck;

/// 无节往返：存活清单 `None`（无 CHECK 表 / 未删到约束的 DROP）时载荷即
/// 既有四字段形态——字节面逐字节不变（S13 见证：body = 8B tx_id + u16 len
/// + name + 4B + 4B；Display 保持既有形态）。
#[test]
fn column_narrowing_without_surviving_section_roundtrip() {
    let record = WalRecord::ColumnNarrowing {
        tx_id: 7,
        table_name: "t".to_string(),
        removed_column_index: 2,
        new_column_count: 2,
        surviving_checks: None,
    };
    let serialized = record.serialize();
    // 帧 = [type:1B][len:4B][body][无 CRC]；body 长度逐字段计。
    let expected_body = 8 + 2 + "t".len() + 4 + 4;
    assert_eq!(
        serialized.len(),
        5 + expected_body,
        "no-section payload must match the pre-D13 byte face: {:?}",
        serialized
    );
    let (deserialized, consumed) = WalRecord::deserialize(&serialized).unwrap();
    assert_eq!(consumed, serialized.len());
    assert_eq!(record, deserialized);
    assert!(
        !deserialized.to_string().contains("surviving_checks"),
        "no-section Display keeps the pre-D13 form: {}",
        deserialized
    );
}

/// 有节往返：存活清单经载荷尾段还原（条目顺序、名字与表达式文本逐一相等）。
#[test]
fn column_narrowing_with_surviving_section_roundtrip() {
    let checks = vec![
        StoredCheck {
            name: "keep_chk".to_string(),
            expr: "v > 100".to_string(),
        },
        StoredCheck {
            name: "other_chk".to_string(),
            expr: "s IN ('x', 'y')".to_string(),
        },
    ];
    let record = WalRecord::ColumnNarrowing {
        tx_id: 9,
        table_name: "m".to_string(),
        removed_column_index: 1,
        new_column_count: 2,
        surviving_checks: Some(checks),
    };
    let serialized = record.serialize();
    let (deserialized, consumed) = WalRecord::deserialize(&serialized).unwrap();
    assert_eq!(consumed, serialized.len());
    assert_eq!(
        record, deserialized,
        "surviving checks must round-trip entry by entry"
    );
    assert!(
        deserialized.to_string().contains("surviving_checks=2"),
        "Display must carry the section count: {}",
        deserialized
    );
}

/// 空清单节往返：全部约束被连带移除时 `Some(vec![])`——节存在（count=0），
/// 与 `None`（清单未变化）可区分。
#[test]
fn column_narrowing_empty_surviving_section_roundtrip() {
    let record = WalRecord::ColumnNarrowing {
        tx_id: 11,
        table_name: "t".to_string(),
        removed_column_index: 0,
        new_column_count: 1,
        surviving_checks: Some(Vec::new()),
    };
    let serialized = record.serialize();
    // count=0 节占 2 字节：比无节形态恰好多 2。
    let no_section = WalRecord::ColumnNarrowing {
        tx_id: 11,
        table_name: "t".to_string(),
        removed_column_index: 0,
        new_column_count: 1,
        surviving_checks: None,
    };
    assert_eq!(
        serialized.len(),
        no_section.serialize().len() + 2,
        "empty section adds exactly the u16 count: {:?}",
        serialized
    );
    let (deserialized, consumed) = WalRecord::deserialize(&serialized).unwrap();
    assert_eq!(consumed, serialized.len());
    assert_eq!(record, deserialized);
}

/// 节解析失败显式报 `IncompleteRecord`（帧长度自洽但清单条目截断——静默
/// 读空会丢存活清单，重开后砖化或静默丢约束）。
#[test]
fn column_narrowing_truncated_section_is_incomplete() {
    // 手工构造帧：[type=0x0A][len:4B][body = 既有四字段 + u16 count=1（无条目）]。
    let mut body = Vec::new();
    body.extend_from_slice(&7u64.to_le_bytes());
    // 表名 "t"：[u16 len][bytes]（serialize_string 同形，手工展开避免为测试
    // 扩导出面）。
    body.extend_from_slice(&1u16.to_le_bytes());
    body.extend_from_slice(b"t");
    body.extend_from_slice(&1u32.to_le_bytes());
    body.extend_from_slice(&1u32.to_le_bytes());
    body.extend_from_slice(&1u16.to_le_bytes());
    let mut frame = vec![0x0A];
    frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
    frame.extend_from_slice(&body);
    let result = WalRecord::deserialize(&frame);
    assert!(
        matches!(result, Err(WalError::IncompleteRecord)),
        "truncated section must fail loudly, got {result:?}"
    );
}

// ---------------------------------------------------------------------------
// fix-batch-call-arg-and-drop-rewrite Iter001（T5 / D3）：ColumnNarrowingV2
// （0x0E）——载荷 = tx_id | table | removed_index | new_count |
// dropped_column_name | [可选存活 CHECK 尾段（形状同 0x0A）]。0x0A 的编码、
// 解码、语义零改动（上节用例保持全绿即见证）。
// ---------------------------------------------------------------------------

/// V2 无节往返：载荷携带被删列名；Display 点名 dropped_column。
#[test]
fn column_narrowing_v2_without_surviving_section_roundtrip() {
    let record = WalRecord::ColumnNarrowingV2 {
        tx_id: 7,
        table_name: "t".to_string(),
        removed_column_index: 1,
        new_column_count: 2,
        dropped_column_name: "v".to_string(),
        surviving_checks: None,
    };
    let serialized = record.serialize();
    // body = 8B tx + u16 len + table + 4B + 4B + u16 len + name。
    let expected_body = 8 + 2 + "t".len() + 4 + 4 + 2 + "v".len();
    assert_eq!(
        serialized.len(),
        5 + expected_body,
        "V2 no-section payload must be tx|table|index|count|name: {:?}",
        serialized
    );
    assert_eq!(serialized[0], 0x0E, "V2 frame type byte must be 0x0E");
    let (deserialized, consumed) = WalRecord::deserialize(&serialized).unwrap();
    assert_eq!(consumed, serialized.len());
    assert_eq!(record, deserialized);
    assert!(
        deserialized.to_string().contains("dropped_column=v"),
        "V2 Display must name the dropped column: {}",
        deserialized
    );
}

/// V2 有节往返：存活清单尾段（形状同 0x0A）逐条还原。
#[test]
fn column_narrowing_v2_with_surviving_section_roundtrip() {
    let checks = vec![StoredCheck {
        name: "keep_chk".to_string(),
        expr: "w > 100".to_string(),
    }];
    let record = WalRecord::ColumnNarrowingV2 {
        tx_id: 9,
        table_name: "m".to_string(),
        removed_column_index: 1,
        new_column_count: 2,
        dropped_column_name: "v".to_string(),
        surviving_checks: Some(checks),
    };
    let serialized = record.serialize();
    let (deserialized, consumed) = WalRecord::deserialize(&serialized).unwrap();
    assert_eq!(consumed, serialized.len());
    assert_eq!(
        record, deserialized,
        "V2 surviving checks must round-trip entry by entry"
    );
    assert!(
        deserialized.to_string().contains("surviving_checks=1"),
        "V2 Display must carry the section count: {}",
        deserialized
    );
}

/// V2 节解析失败显式报 `IncompleteRecord`（与 0x0A 同纪律）。
#[test]
fn column_narrowing_v2_truncated_section_is_incomplete() {
    // 手工构造帧：[type=0x0E][len:4B][body = 五字段 + u16 count=1（无条目）]。
    let mut body = Vec::new();
    body.extend_from_slice(&7u64.to_le_bytes());
    body.extend_from_slice(&1u16.to_le_bytes());
    body.extend_from_slice(b"t");
    body.extend_from_slice(&1u32.to_le_bytes());
    body.extend_from_slice(&1u32.to_le_bytes());
    body.extend_from_slice(&1u16.to_le_bytes());
    body.extend_from_slice(b"v");
    body.extend_from_slice(&1u16.to_le_bytes());
    let mut frame = vec![0x0E];
    frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
    frame.extend_from_slice(&body);
    let result = WalRecord::deserialize(&frame);
    assert!(
        matches!(result, Err(WalError::IncompleteRecord)),
        "V2 truncated section must fail loudly, got {result:?}"
    );
}
