//! Tuple serialization/deserialization for data page rows.
//!
//! Binary format per column:
//!   Int       = [0x01][8 bytes i64 LE]
//!   String    = [0x02][2 bytes len LE][N bytes UTF-8]
//!   LongStr   = [0x08][4 bytes len LE][N bytes UTF-8] (len > 65535 only, MS27 T1)
//!   Null      = [0x03]
//!   Float     = [0x04][8 bytes f64 LE]
//!   Bool      = [0x05][1 byte 0/1]
//!   Date      = [0x06][4 bytes i32 LE] (MS13: days since 0001-01-01)
//!   Timestamp = [0x07][8 bytes i64 LE] (MS13: Unix epoch microseconds)
//!   Decimal   = [0x09][u8 scale][16 bytes i128 LE]
//!   Blob      = [0x0A][2 bytes len LE][N bytes] (len <= 65535)
//!   LongBlob  = [0x0B][4 bytes len LE][N bytes] (len > 65535)

use crate::executor::ValueRef;
use crate::storage::{Result, StorageError};
use crate::Value;
use std::io;

/// Tag bytes embedded in the serialized tuple stream.
///
/// MS24 Iter000: `pub(crate)` so the catalog's DEFAULT-value payload section
/// reuses the exact same tag domain (single source — no value drift).
pub(crate) const TAG_INT: u8 = 0x01;
pub(crate) const TAG_STRING: u8 = 0x02;
pub(crate) const TAG_NULL: u8 = 0x03;
pub(crate) const TAG_FLOAT: u8 = 0x04;
pub(crate) const TAG_BOOL: u8 = 0x05;
/// MS13: Date tag (payload 4 bytes LE).
pub(crate) const TAG_DATE: u8 = 0x06;
/// MS13: Timestamp tag (payload 8 bytes LE).
pub(crate) const TAG_TIMESTAMP: u8 = 0x07;
/// MS27 T1: long-string tag (payload `[u32 len LE][bytes]`). Used only when
/// the value exceeds the u16 length prefix of TAG_STRING; ≤65535 keeps the
/// legacy byte layout.
pub(crate) const TAG_LONG_STRING: u8 = 0x08;
/// DECIMAL tag. Payload is `u8 scale` plus little-endian `i128`.
pub(crate) const TAG_DECIMAL: u8 = 0x09;
/// BLOB tag for payloads of at most 65535 bytes: `[u16 len LE][bytes]`.
pub(crate) const TAG_BLOB: u8 = 0x0A;
/// BLOB tag for payloads longer than 65535 bytes: `[u32 len LE][bytes]`.
pub(crate) const TAG_LONG_BLOB: u8 = 0x0B;

/// Values at or below this length use the legacy `[0x02][u16 len]` layout.
const STRING_U16_MAX: usize = u16::MAX as usize;
/// Blobs at or below this length use `[0x0A][u16 len]`.
const BLOB_U16_MAX: usize = u16::MAX as usize;

/// Column type descriptor used as the schema for serialization / deserialization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ColumnType {
    /// Signed 64-bit integer column.
    Int,
    /// Variable-length UTF-8 string column with a maximum byte length.
    String(u16),
    /// 64-bit floating-point column.
    Float,
    /// Boolean column.
    Bool,
    /// Date column (MS13: days since 0001-01-01).
    Date,
    /// Timestamp column (MS13: Unix epoch microseconds, no time zone).
    Timestamp,
    /// Exact decimal column. `precision` is the total number of digits.
    Decimal { precision: u8, scale: u8 },
    /// Byte-string column. The declaration carries no length.
    Blob,
}

impl ColumnType {
    /// MS61 Iteration 002 (T6-a): the single authority for this column
    /// type's SQL name — SQL standard long names (ISS12: INT→INTEGER,
    /// STRING→TEXT, BOOL→BOOLEAN; FLOAT/DATE/TIMESTAMP unchanged), with
    /// the declared `DECIMAL(p,s)` precision/scale payload. Previously this
    /// word table lived only in `cli::lifecycle::column_type_sql`; the cli
    /// renderer now forwards here so every consumer (schema/dump/`.schema`
    /// and the `__columns.column_type` system-table projection) shares one
    /// source.
    pub fn sql_name(&self) -> String {
        match self {
            ColumnType::Int => "INTEGER".to_string(),
            ColumnType::Float => "FLOAT".to_string(),
            ColumnType::Bool => "BOOLEAN".to_string(),
            ColumnType::Date => "DATE".to_string(),
            ColumnType::Timestamp => "TIMESTAMP".to_string(),
            ColumnType::String(_) => "TEXT".to_string(),
            ColumnType::Decimal { precision, scale } => {
                format!("DECIMAL({precision},{scale})")
            }
            ColumnType::Blob => "BLOB".to_string(),
        }
    }
}

/// Return the total number of bytes required to serialize the given values
/// according to `schema`.  Panics when `values.len() != schema.len()`.
pub fn compute_tuple_size(values: &[Value], schema: &[ColumnType]) -> usize {
    assert_eq!(values.len(), schema.len());
    values
        .iter()
        .map(|value| match value {
            Value::Int(_) => 1 + 8,
            Value::String(s) => {
                if s.len() > STRING_U16_MAX {
                    1 + 4 + s.len()
                } else {
                    1 + 2 + s.len()
                }
            }
            Value::Null => 1,
            Value::Float(_) => 1 + 8,
            Value::Bool(_) => 1 + 1,
            Value::Date(_) => 1 + 4,
            Value::Timestamp(_) => 1 + 8,
            Value::Decimal(_) => 1 + 17,
            Value::Blob(bytes) => {
                if bytes.len() > BLOB_U16_MAX {
                    1 + 4 + bytes.len()
                } else {
                    1 + 2 + bytes.len()
                }
            }
        })
        .sum()
}

/// Serialize `values` into `buf` following the column types declared in `schema`.
///
/// Returns the number of bytes written.  Panics when the lengths of `values`
/// and `schema` differ.
pub fn serialize_tuple(values: &[Value], schema: &[ColumnType], buf: &mut [u8]) -> Result<usize> {
    assert_eq!(values.len(), schema.len());

    fn err_too_small() -> StorageError {
        StorageError::Io(io::Error::new(io::ErrorKind::WriteZero, "buffer too small"))
    }

    let mut pos = 0;
    for value in values {
        match value {
            Value::Int(n) => {
                if pos + 9 > buf.len() {
                    return Err(err_too_small());
                }
                buf[pos] = TAG_INT;
                buf[pos + 1..pos + 9].copy_from_slice(&n.to_le_bytes());
                pos += 9;
            }
            Value::String(s) => {
                let bytes = s.as_bytes();
                if bytes.len() > STRING_U16_MAX {
                    // MS27 T1: u32 length prefix — the `as u16` cast would
                    // silently wrap and the tail bytes were lost on decode.
                    if pos + 5 + bytes.len() > buf.len() {
                        return Err(err_too_small());
                    }
                    buf[pos] = TAG_LONG_STRING;
                    buf[pos + 1..pos + 5].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
                    buf[pos + 5..pos + 5 + bytes.len()].copy_from_slice(bytes);
                    pos += 5 + bytes.len();
                } else {
                    let len = bytes.len() as u16;
                    if pos + 3 + bytes.len() > buf.len() {
                        return Err(err_too_small());
                    }
                    buf[pos] = TAG_STRING;
                    buf[pos + 1..pos + 3].copy_from_slice(&len.to_le_bytes());
                    buf[pos + 3..pos + 3 + bytes.len()].copy_from_slice(bytes);
                    pos += 3 + bytes.len();
                }
            }
            Value::Null => {
                if pos + 1 > buf.len() {
                    return Err(err_too_small());
                }
                buf[pos] = TAG_NULL;
                pos += 1;
            }
            Value::Float(f) => {
                if pos + 9 > buf.len() {
                    return Err(err_too_small());
                }
                buf[pos] = TAG_FLOAT;
                buf[pos + 1..pos + 9].copy_from_slice(&f.to_le_bytes());
                pos += 9;
            }
            Value::Bool(b) => {
                if pos + 2 > buf.len() {
                    return Err(err_too_small());
                }
                buf[pos] = TAG_BOOL;
                buf[pos + 1] = if *b { 1 } else { 0 };
                pos += 2;
            }
            Value::Date(d) => {
                if pos + 5 > buf.len() {
                    return Err(err_too_small());
                }
                buf[pos] = TAG_DATE;
                buf[pos + 1..pos + 5].copy_from_slice(&d.to_le_bytes());
                pos += 5;
            }
            Value::Timestamp(t) => {
                if pos + 9 > buf.len() {
                    return Err(err_too_small());
                }
                buf[pos] = TAG_TIMESTAMP;
                buf[pos + 1..pos + 9].copy_from_slice(&t.to_le_bytes());
                pos += 9;
            }
            Value::Decimal(bytes) => {
                if pos + 18 > buf.len() {
                    return Err(err_too_small());
                }
                buf[pos] = TAG_DECIMAL;
                buf[pos + 1..pos + 18].copy_from_slice(bytes);
                pos += 18;
            }
            Value::Blob(bytes) => {
                if bytes.len() > BLOB_U16_MAX {
                    if pos + 5 + bytes.len() > buf.len() {
                        return Err(err_too_small());
                    }
                    buf[pos] = TAG_LONG_BLOB;
                    buf[pos + 1..pos + 5].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
                    buf[pos + 5..pos + 5 + bytes.len()].copy_from_slice(bytes);
                    pos += 5 + bytes.len();
                } else {
                    if pos + 3 + bytes.len() > buf.len() {
                        return Err(err_too_small());
                    }
                    buf[pos] = TAG_BLOB;
                    buf[pos + 1..pos + 3].copy_from_slice(&(bytes.len() as u16).to_le_bytes());
                    buf[pos + 3..pos + 3 + bytes.len()].copy_from_slice(bytes);
                    pos += 3 + bytes.len();
                }
            }
        }
    }
    Ok(pos)
}

/// Deserialize a tuple from `data` using the column types in `schema`.
///
/// Returns a `Vec<Value>` with one element per column, or a `StorageError`
/// when the buffer is truncated or contains malformed data.
///
/// MS21 Iter003 (T3-a/D9): thin exact-width wrapper over
/// [`deserialize_tuple_width`] — a row shorter than the schema is an error
/// here (legacy semantics), while the width-aware entry pads the missing
/// tail.
pub fn deserialize_tuple(data: &[u8], schema: &[ColumnType]) -> Result<Vec<Value>> {
    let (values, actual) = deserialize_tuple_width(data, schema)?;
    if actual != schema.len() {
        return Err(StorageError::Io(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "truncated tuple: expected tag byte",
        )));
    }
    Ok(values)
}

/// MS21 Iter003 (T3-a/D9): width-aware row decode. Values are
/// self-describing (tag byte per value), so a row may physically carry
/// fewer or more values than the current schema width:
///
/// - **Narrow row** (written before a trailing `ALTER TABLE ADD COLUMN`):
///   decodes its prefix, pads the missing tail with `Value::Null` and
///   returns `actual` = the decoded value count. The caller applies the
///   declared DEFAULTs via [`overlay_row_defaults`] (or uses the combined
///   [`deserialize_row`]).
/// - **Wide row** (written before a `DROP COLUMN`): trailing bytes beyond
///   `schema.len()` decoded values are ignored.
/// - Mid-value truncation and unknown tags still error — a torn row must
///   not silently decode to a wrong-width result.
///
/// Returns `(values padded to schema width, actual decoded count)`.
pub fn deserialize_tuple_width(data: &[u8], schema: &[ColumnType]) -> Result<(Vec<Value>, usize)> {
    fn eof(what: &str) -> StorageError {
        StorageError::Io(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            format!("truncated tuple: {what}"),
        ))
    }

    let mut pos = 0;
    let mut values = Vec::with_capacity(schema.len());

    for _col_type in schema {
        if pos >= data.len() {
            // Narrow row: pad the missing tail with NULL; the DEFAULT
            // overlay happens caller-side.
            let actual = values.len();
            values.resize(schema.len(), Value::Null);
            return Ok((values, actual));
        }
        let tag = data[pos];
        pos += 1;

        match tag {
            TAG_INT => {
                if pos + 8 > data.len() {
                    return Err(eof("expected 8 bytes for i64"));
                }
                let bytes = [
                    data[pos],
                    data[pos + 1],
                    data[pos + 2],
                    data[pos + 3],
                    data[pos + 4],
                    data[pos + 5],
                    data[pos + 6],
                    data[pos + 7],
                ];
                values.push(Value::Int(i64::from_le_bytes(bytes)));
                pos += 8;
            }
            TAG_STRING => {
                if pos + 2 > data.len() {
                    return Err(eof("expected 2 bytes for string length"));
                }
                let len = u16::from_le_bytes([data[pos], data[pos + 1]]) as usize;
                pos += 2;
                if pos + len > data.len() {
                    return Err(eof("expected string payload"));
                }
                let s = String::from_utf8(data[pos..pos + len].to_vec())
                    .map_err(|e| StorageError::Io(io::Error::new(io::ErrorKind::InvalidData, e)))?;
                values.push(Value::String(s));
                pos += len;
            }
            TAG_NULL => {
                values.push(Value::Null);
            }
            TAG_LONG_STRING => {
                if pos + 4 > data.len() {
                    return Err(eof("expected 4 bytes for long string length"));
                }
                let len =
                    u32::from_le_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]])
                        as usize;
                pos += 4;
                if pos + len > data.len() {
                    return Err(eof("expected long string payload"));
                }
                let s = String::from_utf8(data[pos..pos + len].to_vec())
                    .map_err(|e| StorageError::Io(io::Error::new(io::ErrorKind::InvalidData, e)))?;
                values.push(Value::String(s));
                pos += len;
            }
            TAG_FLOAT => {
                if pos + 8 > data.len() {
                    return Err(eof("expected 8 bytes for f64"));
                }
                let bytes = [
                    data[pos],
                    data[pos + 1],
                    data[pos + 2],
                    data[pos + 3],
                    data[pos + 4],
                    data[pos + 5],
                    data[pos + 6],
                    data[pos + 7],
                ];
                values.push(Value::Float(f64::from_le_bytes(bytes)));
                pos += 8;
            }
            TAG_BOOL => {
                if pos + 1 > data.len() {
                    return Err(eof("expected 1 byte for bool"));
                }
                values.push(Value::Bool(data[pos] != 0));
                pos += 1;
            }
            TAG_DATE => {
                if pos + 4 > data.len() {
                    return Err(eof("expected 4 bytes for date"));
                }
                let bytes = [data[pos], data[pos + 1], data[pos + 2], data[pos + 3]];
                values.push(Value::Date(i32::from_le_bytes(bytes)));
                pos += 4;
            }
            TAG_TIMESTAMP => {
                if pos + 8 > data.len() {
                    return Err(eof("expected 8 bytes for timestamp"));
                }
                let bytes = [
                    data[pos],
                    data[pos + 1],
                    data[pos + 2],
                    data[pos + 3],
                    data[pos + 4],
                    data[pos + 5],
                    data[pos + 6],
                    data[pos + 7],
                ];
                values.push(Value::Timestamp(i64::from_le_bytes(bytes)));
                pos += 8;
            }
            TAG_DECIMAL => {
                if pos + 17 > data.len() {
                    return Err(eof("expected 17 bytes for decimal"));
                }
                let mut packed = [0u8; 17];
                packed.copy_from_slice(&data[pos..pos + 17]);
                values.push(Value::Decimal(packed));
                pos += 17;
            }
            TAG_BLOB => {
                if pos + 2 > data.len() {
                    return Err(eof("expected 2 bytes for blob length"));
                }
                let len = u16::from_le_bytes([data[pos], data[pos + 1]]) as usize;
                pos += 2;
                if pos + len > data.len() {
                    return Err(eof("expected blob payload"));
                }
                values.push(Value::Blob(data[pos..pos + len].to_vec()));
                pos += len;
            }
            TAG_LONG_BLOB => {
                if pos + 4 > data.len() {
                    return Err(eof("expected 4 bytes for long blob length"));
                }
                let len =
                    u32::from_le_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]])
                        as usize;
                pos += 4;
                if pos + len > data.len() {
                    return Err(eof("expected long blob payload"));
                }
                values.push(Value::Blob(data[pos..pos + len].to_vec()));
                pos += len;
            }
            other => {
                return Err(StorageError::Io(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unknown tag byte: {other:#x}"),
                )));
            }
        }
    }

    Ok((values, schema.len()))
}

/// MS21 Iter003 (T3-a/D9): apply the declared DEFAULT literals to a
/// width-aware decoded row — every position at or beyond `actual` (the
/// missing tail of a narrow legacy row) reads back its declared default,
/// or NULL when the column declares none.
pub fn overlay_row_defaults(values: &mut [Value], actual: usize, defaults: &[Option<Value>]) {
    for (i, v) in values.iter_mut().enumerate().skip(actual) {
        *v = defaults.get(i).cloned().flatten().unwrap_or(Value::Null);
    }
}

/// MS21 Iter003 (T3-a/D9): width-aware row decode + DEFAULT overlay in one
/// step — the single read-back entry for every row-data consumer (scans,
/// DML read-backs, index backfill, recovery key extraction), so runtime
/// reads and recovery stay same-sourced.
pub fn deserialize_row(
    data: &[u8],
    schema: &[ColumnType],
    defaults: &[Option<Value>],
) -> Result<Vec<Value>> {
    let (mut values, actual) = deserialize_tuple_width(data, schema)?;
    overlay_row_defaults(&mut values, actual, defaults);
    Ok(values)
}

/// Zero-copy deserialize: returns `Vec<ValueRef<'a>>` borrowing from `data`.
/// Reuses the same 5 tag bytes as `deserialize_tuple` (TAG_INT / TAG_STRING
/// / TAG_NULL / TAG_FLOAT / TAG_BOOL). TAG_STRING borrows via `str::from_utf8`
/// without allocating. Call `.to_value()` to convert to owned `Value`.
///
/// Allocation: `Vec<ValueRef>` header (~24B) + 8B × schema.len() (stack-only
/// `Copy` enum). No `String` allocation.
pub fn deserialize_value_refs<'a>(
    data: &'a [u8],
    schema: &[ColumnType],
) -> Result<Vec<ValueRef<'a>>> {
    fn eof(what: &str) -> StorageError {
        StorageError::Io(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            format!("truncated tuple: {what}"),
        ))
    }

    let mut pos = 0;
    let mut values = Vec::with_capacity(schema.len());

    for _col_type in schema {
        if pos >= data.len() {
            return Err(eof("expected tag byte"));
        }
        let tag = data[pos];
        pos += 1;

        match tag {
            TAG_INT => {
                if pos + 8 > data.len() {
                    return Err(eof("expected 8 bytes for i64"));
                }
                let bytes = [
                    data[pos],
                    data[pos + 1],
                    data[pos + 2],
                    data[pos + 3],
                    data[pos + 4],
                    data[pos + 5],
                    data[pos + 6],
                    data[pos + 7],
                ];
                values.push(ValueRef::Int(i64::from_le_bytes(bytes)));
                pos += 8;
            }
            TAG_STRING => {
                if pos + 2 > data.len() {
                    return Err(eof("expected 2 bytes for string length"));
                }
                let len = u16::from_le_bytes([data[pos], data[pos + 1]]) as usize;
                pos += 2;
                if pos + len > data.len() {
                    return Err(eof("expected string payload"));
                }
                let s = std::str::from_utf8(&data[pos..pos + len])
                    .map_err(|e| StorageError::Io(io::Error::new(io::ErrorKind::InvalidData, e)))?;
                values.push(ValueRef::Text(s));
                pos += len;
            }
            TAG_NULL => {
                values.push(ValueRef::Null);
            }
            TAG_LONG_STRING => {
                if pos + 4 > data.len() {
                    return Err(eof("expected 4 bytes for long string length"));
                }
                let len =
                    u32::from_le_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]])
                        as usize;
                pos += 4;
                if pos + len > data.len() {
                    return Err(eof("expected long string payload"));
                }
                let s = std::str::from_utf8(&data[pos..pos + len])
                    .map_err(|e| StorageError::Io(io::Error::new(io::ErrorKind::InvalidData, e)))?;
                values.push(ValueRef::Text(s));
                pos += len;
            }
            TAG_FLOAT => {
                if pos + 8 > data.len() {
                    return Err(eof("expected 8 bytes for f64"));
                }
                let bytes = [
                    data[pos],
                    data[pos + 1],
                    data[pos + 2],
                    data[pos + 3],
                    data[pos + 4],
                    data[pos + 5],
                    data[pos + 6],
                    data[pos + 7],
                ];
                values.push(ValueRef::Float(f64::from_le_bytes(bytes)));
                pos += 8;
            }
            TAG_BOOL => {
                if pos + 1 > data.len() {
                    return Err(eof("expected 1 byte for bool"));
                }
                values.push(ValueRef::Bool(data[pos] != 0));
                pos += 1;
            }
            TAG_DATE => {
                if pos + 4 > data.len() {
                    return Err(eof("expected 4 bytes for date"));
                }
                let bytes = [data[pos], data[pos + 1], data[pos + 2], data[pos + 3]];
                values.push(ValueRef::Date(i32::from_le_bytes(bytes)));
                pos += 4;
            }
            TAG_TIMESTAMP => {
                if pos + 8 > data.len() {
                    return Err(eof("expected 8 bytes for timestamp"));
                }
                let bytes = [
                    data[pos],
                    data[pos + 1],
                    data[pos + 2],
                    data[pos + 3],
                    data[pos + 4],
                    data[pos + 5],
                    data[pos + 6],
                    data[pos + 7],
                ];
                values.push(ValueRef::Timestamp(i64::from_le_bytes(bytes)));
                pos += 8;
            }
            TAG_DECIMAL => {
                if pos + 17 > data.len() {
                    return Err(eof("expected 17 bytes for decimal"));
                }
                values.push(ValueRef::Decimal(&data[pos..pos + 17]));
                pos += 17;
            }
            TAG_BLOB => {
                if pos + 2 > data.len() {
                    return Err(eof("expected 2 bytes for blob length"));
                }
                let len = u16::from_le_bytes([data[pos], data[pos + 1]]) as usize;
                pos += 2;
                if pos + len > data.len() {
                    return Err(eof("expected blob payload"));
                }
                values.push(ValueRef::Blob(&data[pos..pos + len]));
                pos += len;
            }
            TAG_LONG_BLOB => {
                if pos + 4 > data.len() {
                    return Err(eof("expected 4 bytes for long blob length"));
                }
                let len =
                    u32::from_le_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]])
                        as usize;
                pos += 4;
                if pos + len > data.len() {
                    return Err(eof("expected long blob payload"));
                }
                values.push(ValueRef::Blob(&data[pos..pos + len]));
                pos += len;
            }
            other => {
                return Err(StorageError::Io(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unknown tag byte: {other:#x}"),
                )));
            }
        }
    }

    Ok(values)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::ValueRef;

    /// MS61 Iteration 002 (T6-a): the eight SQL-name renderings match the
    /// legacy `cli::lifecycle::column_type_sql` word table byte-for-byte
    /// (INTEGER/TEXT/FLOAT/BOOLEAN/DATE/TIMESTAMP/DECIMAL(p,s)/BLOB).
    #[test]
    fn column_type_sql_name_matches_legacy_cli_word_table() {
        assert_eq!(ColumnType::Int.sql_name(), "INTEGER");
        assert_eq!(ColumnType::String(42).sql_name(), "TEXT");
        assert_eq!(ColumnType::Float.sql_name(), "FLOAT");
        assert_eq!(ColumnType::Bool.sql_name(), "BOOLEAN");
        assert_eq!(ColumnType::Date.sql_name(), "DATE");
        assert_eq!(ColumnType::Timestamp.sql_name(), "TIMESTAMP");
        assert_eq!(
            ColumnType::Decimal {
                precision: 10,
                scale: 2
            }
            .sql_name(),
            "DECIMAL(10,2)"
        );
        assert_eq!(ColumnType::Blob.sql_name(), "BLOB");
    }

    fn roundtrip_single(value: Value, col_type: ColumnType) -> Value {
        let schema = [col_type];
        let size = compute_tuple_size(std::slice::from_ref(&value), &schema);
        let mut buf = vec![0u8; size];
        let written = serialize_tuple(&[value], &schema, &mut buf).unwrap();
        assert_eq!(written, size, "written bytes must match computed size");
        let result = deserialize_tuple(&buf[..written], &schema).unwrap();
        assert_eq!(result.len(), 1);
        result.into_iter().next().unwrap()
    }

    #[test]
    fn serialize_int_roundtrip() {
        let v = roundtrip_single(Value::Int(42), ColumnType::Int);
        assert_eq!(v, Value::Int(42));
    }

    #[test]
    fn serialize_string_roundtrip() {
        let v = roundtrip_single(Value::String("hello".into()), ColumnType::String(100));
        assert_eq!(v, Value::String("hello".into()));
    }

    #[test]
    fn serialize_null_roundtrip() {
        let v = roundtrip_single(Value::Null, ColumnType::Int);
        assert_eq!(v, Value::Null);
    }

    #[test]
    fn serialize_mixed() {
        let values = [Value::Int(1), Value::String("a".into()), Value::Int(-5)];
        let schema = [ColumnType::Int, ColumnType::String(50), ColumnType::Int];

        let size = compute_tuple_size(&values, &schema);
        let mut buf = vec![0u8; size];
        let written = serialize_tuple(&values, &schema, &mut buf).unwrap();
        assert_eq!(written, size);

        let result = deserialize_tuple(&buf[..written], &schema).unwrap();
        assert_eq!(result.len(), 3);
        assert_eq!(result[0], Value::Int(1));
        assert_eq!(result[1], Value::String("a".into()));
        assert_eq!(result[2], Value::Int(-5));
    }

    #[test]
    fn deserialize_truncated() {
        let schema = [ColumnType::Int];
        let result = deserialize_tuple(&[0x01], &schema);
        assert!(result.is_err(), "truncated buffer must return error");
    }

    // ===========================================================================
    // MS21 Iteration 003 (T3-a/D9): 宽度感知反序列化与 DEFAULT 覆盖层
    // ===========================================================================

    /// 窄行（ADD COLUMN 前写入的旧行）：按 schema 解码前缀，缺失尾位补
    /// NULL，`actual` = 实际解码值数；恰宽行为既有语义零变化。
    #[test]
    fn width_aware_narrow_row_pads_null_tail() {
        fn ser(values: &[Value], schema: &[ColumnType]) -> Vec<u8> {
            let size = compute_tuple_size(values, schema);
            let mut buf = vec![0u8; size];
            let n = serialize_tuple(values, schema, &mut buf).unwrap();
            buf.truncate(n);
            buf
        }
        let schema = [
            ColumnType::Int,
            ColumnType::String(10),
            ColumnType::Int,
            ColumnType::Bool,
        ];
        let narrow = ser(&[Value::Int(1), Value::String("a".into())], &schema[..2]);
        let (values, actual) = deserialize_tuple_width(&narrow, &schema).unwrap();
        assert_eq!(actual, 2, "two values physically present");
        assert_eq!(
            values,
            vec![
                Value::Int(1),
                Value::String("a".into()),
                Value::Null,
                Value::Null
            ]
        );
        // 既有入口对同一行仍显式报错（legacy 语义由薄包装保持）
        assert!(deserialize_tuple(&narrow, &schema).is_err());
    }

    /// 宽行（DROP COLUMN 前写入的旧行）：超出 schema 宽度的尾部字节被忽略。
    #[test]
    fn width_aware_wide_row_truncates_tail() {
        let wide_schema = [
            ColumnType::Int,
            ColumnType::String(10),
            ColumnType::Bool,
            ColumnType::Float,
        ];
        let values_in = vec![
            Value::Int(1),
            Value::String("a".into()),
            Value::Bool(true),
            Value::Float(2.5),
        ];
        let size = compute_tuple_size(&values_in, &wide_schema);
        let mut buf = vec![0u8; size];
        let n = serialize_tuple(&values_in, &wide_schema, &mut buf).unwrap();
        let wide = &buf[..n];

        let schema = [ColumnType::Int, ColumnType::String(10)];
        let (values, actual) = deserialize_tuple_width(wide, &schema).unwrap();
        assert_eq!(actual, 2);
        assert_eq!(values, vec![Value::Int(1), Value::String("a".into())]);
    }

    /// 恰宽行：宽度感知变体与既有 `deserialize_tuple` 输出逐元素等价。
    #[test]
    fn width_aware_exact_row_equals_legacy() {
        let schema = [ColumnType::Int, ColumnType::Bool, ColumnType::Bool];
        let values_in = vec![Value::Int(7), Value::Null, Value::Bool(false)];
        let size = compute_tuple_size(&values_in, &schema);
        let mut buf = vec![0u8; size];
        let n = serialize_tuple(&values_in, &schema, &mut buf).unwrap();
        let row = &buf[..n];

        let (values, actual) = deserialize_tuple_width(row, &schema).unwrap();
        assert_eq!(actual, 3);
        assert_eq!(values, deserialize_tuple(row, &schema).unwrap());
    }

    /// 覆盖层：`actual` 起的缺失位取声明 DEFAULT，无 DEFAULT 回落 NULL；
    /// `actual` 之前解码值不受扰；`deserialize_row` 组合两步。
    #[test]
    fn overlay_defaults_fills_missing_tail() {
        let schema = [ColumnType::Int, ColumnType::Int, ColumnType::Int];
        let narrow_values = vec![Value::Int(1)];
        let size = compute_tuple_size(&narrow_values, &schema[..1]);
        let mut buf = vec![0u8; size];
        let n = serialize_tuple(&narrow_values, &schema[..1], &mut buf).unwrap();
        let narrow = &buf[..n];

        let defaults = vec![None, Some(Value::Int(0)), None];
        let values = deserialize_row(narrow, &schema, &defaults).unwrap();
        assert_eq!(values, vec![Value::Int(1), Value::Int(0), Value::Null]);

        // 显式 NULL 不在缺失位（恰宽行含 NULL）时覆盖层不介入
        let full_values = vec![Value::Int(1), Value::Null, Value::Int(9)];
        let size = compute_tuple_size(&full_values, &schema);
        let mut buf = vec![0u8; size];
        let n = serialize_tuple(&full_values, &schema, &mut buf).unwrap();
        let values = deserialize_row(&buf[..n], &schema, &defaults).unwrap();
        assert_eq!(values, vec![Value::Int(1), Value::Null, Value::Int(9)]);
    }

    #[test]
    fn large_string() {
        let big = "x".repeat(200);
        let v = roundtrip_single(Value::String(big.clone()), ColumnType::String(300));
        assert_eq!(v, Value::String(big));
    }

    #[test]
    fn serialize_float_roundtrip() {
        let v = roundtrip_single(Value::Float(1.23), ColumnType::Float);
        assert_eq!(v, Value::Float(1.23));
    }

    #[test]
    fn serialize_bool_roundtrip() {
        let v = roundtrip_single(Value::Bool(true), ColumnType::Bool);
        assert_eq!(v, Value::Bool(true));

        let v = roundtrip_single(Value::Bool(false), ColumnType::Bool);
        assert_eq!(v, Value::Bool(false));
    }

    #[test]
    fn serialize_mixed_types() {
        let values = [
            Value::Int(42),
            Value::Float(1.5),
            Value::Bool(true),
            Value::String("test".into()),
            Value::Null,
            Value::Bool(false),
        ];
        let schema = [
            ColumnType::Int,
            ColumnType::Float,
            ColumnType::Bool,
            ColumnType::String(50),
            ColumnType::Int, // Null can use any type
            ColumnType::Bool,
        ];

        let size = compute_tuple_size(&values, &schema);
        let mut buf = vec![0u8; size];
        let written = serialize_tuple(&values, &schema, &mut buf).unwrap();
        assert_eq!(written, size);

        let result = deserialize_tuple(&buf[..written], &schema).unwrap();
        assert_eq!(result.len(), 6);
        assert_eq!(result[0], Value::Int(42));
        assert_eq!(result[1], Value::Float(1.5));
        assert_eq!(result[2], Value::Bool(true));
        assert_eq!(result[3], Value::String("test".into()));
        assert_eq!(result[4], Value::Null);
        assert_eq!(result[5], Value::Bool(false));
    }

    #[test]
    fn deserialize_value_refs_string_borrows() {
        // Verify Text variant borrows from data slice, not allocates
        let data = vec![
            0x02, 0x05, 0x00, // TAG_STRING, len=5
            b'h', b'e', b'l', b'l', b'o',
        ];
        let schema = [ColumnType::String(100)];
        let refs = deserialize_value_refs(&data, &schema).unwrap();
        assert_eq!(refs.len(), 1);
        match &refs[0] {
            ValueRef::Text(s) => {
                assert_eq!(*s, "hello");
                // Critical assertion: the str must point into data
                let s_ptr = s.as_ptr();
                let data_ptr = data.as_ptr();
                assert!(
                    s_ptr >= data_ptr,
                    "Text must borrow from data, not allocate"
                );
                assert!(
                    s_ptr < unsafe { data_ptr.add(data.len()) },
                    "Text must point inside data"
                );
            }
            _ => panic!("expected Text"),
        }
    }

    #[test]
    fn deserialize_value_refs_int_roundtrip() {
        let data = [0x01, 42, 0, 0, 0, 0, 0, 0, 0]; // TAG_INT + i64=42 LE
        let schema = [ColumnType::Int];
        let refs = deserialize_value_refs(&data, &schema).unwrap();
        assert_eq!(refs, vec![ValueRef::Int(42)]);
    }

    #[test]
    fn deserialize_value_refs_truncated() {
        let data = [0x01]; // TAG_INT but no payload
        let schema = [ColumnType::Int];
        assert!(deserialize_value_refs(&data, &schema).is_err());
    }

    #[test]
    fn deserialize_value_refs_invalid_utf8() {
        let data = vec![
            0x02, 0x02, 0x00, // TAG_STRING, len=2
            0xFF, 0xFE, // invalid UTF-8
        ];
        let schema = [ColumnType::String(100)];
        assert!(deserialize_value_refs(&data, &schema).is_err());
    }

    #[test]
    fn deserialize_value_refs_mixed_types() {
        // [Int(42), Float(1.5), Bool(true), Text("hi"), Null, Bool(false)]
        let data = vec![
            0x01, 42, 0, 0, 0, 0, 0, 0, 0, // Int
            0x04, 0, 0, 0, 0, 0, 0, 0xf8, 0x3f, // Float 1.5 LE (0x3FF8000000000000)
            0x05, 0x01, // Bool true
            0x02, 0x02, 0x00, b'h', b'i', // String "hi"
            0x03, // Null
            0x05, 0x00, // Bool false
        ];
        let schema = [
            ColumnType::Int,
            ColumnType::Float,
            ColumnType::Bool,
            ColumnType::String(50),
            ColumnType::Int,
            ColumnType::Bool,
        ];
        let refs = deserialize_value_refs(&data, &schema).unwrap();
        assert_eq!(refs.len(), 6);
        assert_eq!(refs[0], ValueRef::Int(42));
        assert_eq!(refs[1], ValueRef::Float(1.5));
        assert_eq!(refs[2], ValueRef::Bool(true));
        assert_eq!(refs[3], ValueRef::Text("hi"));
        assert_eq!(refs[4], ValueRef::Null);
        assert_eq!(refs[5], ValueRef::Bool(false));
    }

    #[test]
    fn serialize_date_roundtrip() {
        let v = roundtrip_single(Value::Date(19792), ColumnType::Date);
        assert_eq!(v, Value::Date(19792));
    }

    #[test]
    fn serialize_timestamp_roundtrip() {
        let v = roundtrip_single(
            Value::Timestamp(1_705_306_200_123_456),
            ColumnType::Timestamp,
        );
        assert_eq!(v, Value::Timestamp(1_705_306_200_123_456));
    }

    #[test]
    fn datetime_tags_have_declared_widths() {
        // Date = tag + 4B LE；Timestamp = tag + 8B LE
        let schema = [ColumnType::Date];
        assert_eq!(compute_tuple_size(&[Value::Date(0)], &schema), 5);
        let schema = [ColumnType::Timestamp];
        assert_eq!(compute_tuple_size(&[Value::Timestamp(0)], &schema), 9);
    }

    #[test]
    fn deserialize_truncated_date_and_timestamp() {
        let data = [0x06, 1, 2]; // TAG_DATE + 2/4 字节负载
        assert!(deserialize_tuple(&data, &[ColumnType::Date]).is_err());
        let data = [0x07, 1, 2, 3, 4, 5, 6, 7]; // TAG_TIMESTAMP + 7/8 字节负载
        assert!(deserialize_tuple(&data, &[ColumnType::Timestamp]).is_err());
    }

    #[test]
    fn deserialize_unknown_tag_rejected() {
        // MS27 T1: 0x08 is now TAG_LONG_STRING; the unknown-tag probe moved
        // to an unused byte (0x7F). Assertion semantics unchanged.
        let data = [0x7F, 0, 0, 0];
        assert!(deserialize_tuple(&data, &[ColumnType::Int]).is_err());
        assert!(deserialize_value_refs(&data, &[ColumnType::Int]).is_err());
    }

    // ===========================================================================
    // MS27 Iteration 000 (T1): long-string representation (TAG_LONG_STRING 0x08)
    // ===========================================================================

    /// Strings above 65535B roundtrip through all decode entries; the value is
    /// no longer silently truncated by the `as u16` length cast (old behavior
    /// wrote a wrapped 2-byte length and dropped the tail bytes on decode).
    #[test]
    fn long_string_over_65535_roundtrip_all_entries() {
        let big = "x".repeat(70_000);
        let value = Value::String(big.clone());
        let schema = [ColumnType::String(u16::MAX)];

        let size = compute_tuple_size(std::slice::from_ref(&value), &schema);
        assert_eq!(size, 1 + 4 + big.len(), "u32 length prefix layout");
        let mut buf = vec![0u8; size];
        let written = serialize_tuple(std::slice::from_ref(&value), &schema, &mut buf).unwrap();
        assert_eq!(written, size);

        let (values, actual) = deserialize_tuple_width(&buf[..written], &schema).unwrap();
        assert_eq!(actual, 1);
        assert_eq!(values[0], value);

        let refs = deserialize_value_refs(&buf[..written], &schema).unwrap();
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].to_value(), value);
    }

    /// Tag switch point: exactly 65535 bytes stays on the legacy
    /// `[0x02][u16 len]` layout byte-for-byte; 65536 bytes switches to
    /// `[0x08][u32 len]`.
    #[test]
    fn tag_switch_at_65535_65536_boundary() {
        let schema = [ColumnType::String(u16::MAX)];

        let s65535 = Value::String("a".repeat(65_535));
        let size = compute_tuple_size(std::slice::from_ref(&s65535), &schema);
        assert_eq!(size, 1 + 2 + 65_535, "legacy u16 layout size at 65535");
        let mut buf = vec![0u8; size];
        serialize_tuple(std::slice::from_ref(&s65535), &schema, &mut buf).unwrap();
        assert_eq!(buf[0], TAG_STRING, "65535 stays on TAG_STRING");
        assert_eq!(
            deserialize_tuple(&buf, &schema).unwrap(),
            vec![s65535],
            "65535 roundtrips byte-identical"
        );

        let s65536 = Value::String("b".repeat(65_536));
        let size = compute_tuple_size(std::slice::from_ref(&s65536), &schema);
        assert_eq!(size, 1 + 4 + 65_536, "u32 layout size at 65536");
        let mut buf = vec![0u8; size];
        serialize_tuple(std::slice::from_ref(&s65536), &schema, &mut buf).unwrap();
        assert_eq!(buf[0], TAG_LONG_STRING, "65536 switches to TAG_LONG_STRING");
        assert_eq!(
            u32::from_le_bytes([buf[1], buf[2], buf[3], buf[4]]),
            65_536,
            "u32 length prefix carries the full length"
        );
        assert_eq!(deserialize_tuple(&buf, &schema).unwrap(), vec![s65536]);
    }

    /// Mixed tuple: a long-string column coexists with other columns and
    /// decodes positionally through the width-aware entry.
    #[test]
    fn long_string_mixed_tuple_roundtrip() {
        let long = "z".repeat(65_600);
        let values = vec![
            Value::Int(7),
            Value::String(long.clone()),
            Value::Null,
            Value::String("short".into()),
        ];
        let schema = [
            ColumnType::Int,
            ColumnType::String(u16::MAX),
            ColumnType::Int,
            ColumnType::String(100),
        ];

        let size = compute_tuple_size(&values, &schema);
        let mut buf = vec![0u8; size];
        let written = serialize_tuple(&values, &schema, &mut buf).unwrap();
        assert_eq!(written, size);

        let decoded = deserialize_tuple(&buf[..written], &schema).unwrap();
        assert_eq!(decoded, values);

        let refs = deserialize_value_refs(&buf[..written], &schema).unwrap();
        let owned: Vec<Value> = refs.iter().map(|r| r.to_value()).collect();
        assert_eq!(owned, values);
    }

    #[test]
    fn deserialize_value_refs_datetime_roundtrip() {
        let mut data = vec![0x06];
        data.extend_from_slice(&19792i32.to_le_bytes());
        data.push(0x07);
        data.extend_from_slice(&42i64.to_le_bytes());
        let schema = [ColumnType::Date, ColumnType::Timestamp];
        let refs = deserialize_value_refs(&data, &schema).unwrap();
        assert_eq!(refs, vec![ValueRef::Date(19792), ValueRef::Timestamp(42)]);
        assert_eq!(refs[0].to_value(), Value::Date(19792));
        assert_eq!(refs[1].to_value(), Value::Timestamp(42));
    }

    #[test]
    fn decimal_and_blob_round_trip() {
        use crate::storage::catalog::{
            deserialize_catalog_column_row, serialize_catalog_column_row, CatalogColumnRow,
        };
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};

        let decimal = Value::decimal(150, 2);
        let blob = Value::Blob(vec![0x68, 0x69]);
        let schema = [
            ColumnType::Decimal {
                precision: 10,
                scale: 2,
            },
            ColumnType::Blob,
        ];
        let values = vec![decimal.clone(), blob.clone()];
        let size = compute_tuple_size(&values, &schema);
        let mut buf = vec![0u8; size];
        let written = serialize_tuple(&values, &schema, &mut buf).unwrap();
        assert_eq!(written, size);
        assert_eq!(buf[0], 0x09, "DECIMAL value tag");
        assert_eq!(buf[1], 2, "scale byte");
        assert_eq!(i128::from_le_bytes(buf[2..18].try_into().unwrap()), 150);
        let blob_at = 18;
        assert_eq!(buf[blob_at], 0x0A, "short BLOB tag");
        assert_eq!(u16::from_le_bytes([buf[blob_at + 1], buf[blob_at + 2]]), 2);
        assert_eq!(&buf[blob_at + 3..blob_at + 5], &[0x68, 0x69]);
        assert!(!buf[..written].contains(&0xFF), "0xFF is not a value tag");

        let decoded = deserialize_tuple(&buf[..written], &schema).unwrap();
        assert_eq!(decoded[0].decimal_parts(), Some((150, 2)));
        assert_eq!(decoded[1], blob);
        let refs = deserialize_value_refs(&buf[..written], &schema).unwrap();
        assert_eq!(refs[0].to_value().decimal_parts(), Some((150, 2)));
        assert_eq!(refs[1].to_value(), blob);

        let long = Value::Blob(vec![0xAB; 65_536]);
        let long_schema = [ColumnType::Blob];
        let long_size = compute_tuple_size(std::slice::from_ref(&long), &long_schema);
        assert_eq!(long_size, 1 + 4 + 65_536);
        let mut long_buf = vec![0u8; long_size];
        serialize_tuple(std::slice::from_ref(&long), &long_schema, &mut long_buf).unwrap();
        assert_eq!(long_buf[0], 0x0B, "long BLOB tag");
        assert_eq!(
            deserialize_tuple(&long_buf, &long_schema).unwrap(),
            vec![long]
        );

        let old = Value::Int(42);
        let old_schema = [ColumnType::Int];
        let old_size = compute_tuple_size(std::slice::from_ref(&old), &old_schema);
        let mut old_buf = vec![0u8; old_size];
        serialize_tuple(std::slice::from_ref(&old), &old_schema, &mut old_buf).unwrap();
        assert_eq!(old_buf[0], 0x01);
        assert_eq!(
            deserialize_tuple(&old_buf, &old_schema).unwrap(),
            vec![Value::Int(42)]
        );
        assert!(deserialize_tuple(&[0xFF], &[ColumnType::Int]).is_err());

        assert_eq!(Value::decimal(150, 2), Value::decimal(15, 1));
        assert_ne!(Value::decimal(150, 2), Value::decimal(151, 2));
        let hash_of = |value: &Value| {
            let mut hasher = DefaultHasher::new();
            value.hash(&mut hasher);
            hasher.finish()
        };
        assert_eq!(
            hash_of(&Value::decimal(150, 2)),
            hash_of(&Value::decimal(15, 1))
        );

        let col = |name: &str, ty: ColumnType| CatalogColumnRow {
            table_name: "t".into(),
            column_index: 0,
            column_name: name.into(),
            column_type: ty,
            not_null: false,
            unique: false,
            default_value: None,
        };
        let int_row = col("col", ColumnType::Int);
        let int_bytes = serialize_catalog_column_row(&int_row);
        assert_eq!(deserialize_catalog_column_row(&int_bytes).unwrap(), int_row);
        assert_eq!(int_bytes[int_bytes.len() - 3], 0x01);

        let blob_row = col("col", ColumnType::Blob);
        let blob_bytes = serialize_catalog_column_row(&blob_row);
        assert_eq!(blob_bytes.len(), int_bytes.len());
        assert_eq!(blob_bytes[blob_bytes.len() - 3], 0x08);
        assert_eq!(
            deserialize_catalog_column_row(&blob_bytes)
                .unwrap()
                .column_type,
            ColumnType::Blob
        );

        let dec_row = col(
            "col",
            ColumnType::Decimal {
                precision: 10,
                scale: 2,
            },
        );
        let dec_bytes = serialize_catalog_column_row(&dec_row);
        assert_eq!(dec_bytes.len(), int_bytes.len() + 2);
        assert_eq!(dec_bytes[dec_bytes.len() - 5], 0x07);
        assert_eq!(dec_bytes[dec_bytes.len() - 4], 10);
        assert_eq!(dec_bytes[dec_bytes.len() - 3], 2);
        assert_eq!(deserialize_catalog_column_row(&dec_bytes).unwrap(), dec_row);
    }
}
