//! SQL value types for physical plan execution

use super::ValueRef;
use crate::storage::page_format::{Key, MAX_KEY_LEN};
use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};

/// Wire image of a DECIMAL value: `u8 scale` followed by little-endian `i128`.
pub(crate) fn pack_decimal(coefficient: i128, scale: u8) -> [u8; 17] {
    let mut bytes = [0u8; 17];
    bytes[0] = scale;
    bytes[1..].copy_from_slice(&coefficient.to_le_bytes());
    bytes
}

pub(crate) fn unpack_decimal(bytes: &[u8]) -> (i128, u8) {
    let scale = bytes[0];
    let mut raw = [0u8; 16];
    raw.copy_from_slice(&bytes[1..17]);
    (i128::from_le_bytes(raw), scale)
}

/// Drop trailing zeros so 1.50 and 1.5 share one equality and hash image.
pub(crate) fn canonical_decimal(mut coefficient: i128, mut scale: u8) -> (i128, u8) {
    while scale > 0 && coefficient % 10 == 0 {
        coefficient /= 10;
        scale -= 1;
    }
    (coefficient, scale)
}

pub(crate) fn cmp_decimal(a_c: i128, a_s: u8, b_c: i128, b_s: u8) -> Ordering {
    let (a_c, a_s) = canonical_decimal(a_c, a_s);
    let (b_c, b_s) = canonical_decimal(b_c, b_s);
    if a_s == b_s {
        return a_c.cmp(&b_c);
    }
    if a_s < b_s {
        cmp_scaled(a_c, b_s - a_s, b_c)
    } else {
        cmp_scaled(b_c, a_s - b_s, a_c).reverse()
    }
}

/// Compare `coeff * 10^scale_up` with `other`. Overflow means the scaled
/// magnitude does not fit in `i128`, so it is outside `other`'s range.
fn cmp_scaled(coeff: i128, scale_up: u8, other: i128) -> Ordering {
    let mut value = coeff;
    for _ in 0..scale_up {
        match value.checked_mul(10) {
            Some(next) => value = next,
            None => {
                return if coeff >= 0 {
                    Ordering::Greater
                } else {
                    Ordering::Less
                }
            }
        }
    }
    value.cmp(&other)
}

pub(crate) fn format_decimal(coefficient: i128, scale: u8) -> String {
    let negative = coefficient < 0;
    let digits = coefficient.unsigned_abs().to_string();
    let places = scale as usize;
    let body = if places == 0 {
        digits
    } else if digits.len() <= places {
        format!("0.{digits:0>places$}")
    } else {
        let split = digits.len() - places;
        format!("{}.{}", &digits[..split], &digits[split..])
    };
    if negative {
        format!("-{body}")
    } else {
        body
    }
}

pub(crate) fn from_decimal_text(text: &str) -> Option<Value> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let (negative, rest) = if let Some(rest) = text.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = text.strip_prefix('+') {
        (false, rest)
    } else {
        (false, text)
    };
    if rest.is_empty() || !rest.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return None;
    }
    let (int_part, frac_part) = match rest.split_once('.') {
        Some((int_part, frac_part)) => {
            if frac_part.contains('.') {
                return None;
            }
            (int_part, frac_part)
        }
        None => (rest, ""),
    };
    if int_part.is_empty() && frac_part.is_empty() {
        return None;
    }
    if frac_part.len() > u8::MAX as usize {
        return None;
    }
    let digits = format!("{int_part}{frac_part}");
    let trimmed = digits.trim_start_matches('0');
    let coeff_text = if trimmed.is_empty() { "0" } else { trimmed };
    let mut coefficient: i128 = coeff_text.parse().ok()?;
    if negative {
        coefficient = coefficient.checked_neg()?;
    }
    Some(Value::decimal(coefficient, frac_part.len() as u8))
}

pub(crate) fn from_hex_text(text: &str) -> Option<Value> {
    if text.len() % 2 != 0 {
        return None;
    }
    let mut bytes = Vec::with_capacity(text.len() / 2);
    let raw = text.as_bytes();
    let mut index = 0;
    while index < raw.len() {
        let hi = hex_nibble(raw[index])?;
        let lo = hex_nibble(raw[index + 1])?;
        bytes.push((hi << 4) | lo);
        index += 2;
    }
    Some(Value::Blob(bytes))
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn decimal_digits(coefficient: i128) -> u32 {
    let mut magnitude = coefficient.unsigned_abs();
    if magnitude == 0 {
        return 1;
    }
    let mut count = 0;
    while magnitude > 0 {
        magnitude /= 10;
        count += 1;
    }
    count
}

/// Rescale to the column scale when every dropped digit is zero, and reject
/// a coefficient that needs more digits than `precision`.
pub(crate) fn fit_decimal(
    coefficient: i128,
    value_scale: u8,
    precision: u8,
    column_scale: u8,
) -> Option<(i128, u8)> {
    let mut coefficient = coefficient;
    let mut scale = value_scale;
    if scale > column_scale {
        for _ in 0..(scale - column_scale) {
            if coefficient % 10 != 0 {
                return None;
            }
            coefficient /= 10;
            scale -= 1;
        }
    } else {
        for _ in 0..(column_scale - scale) {
            coefficient = coefficient.checked_mul(10)?;
            scale += 1;
        }
    }
    if decimal_digits(coefficient) > u32::from(precision) {
        return None;
    }
    Some((coefficient, scale))
}

pub(crate) fn coerce_decimal_blob_write(
    value: &Value,
    column: &crate::storage::page_format::ColumnType,
    column_name: &str,
) -> Result<Value, crate::storage::StorageError> {
    use crate::storage::page_format::ColumnType as SchemaColumnType;
    use crate::storage::StorageError;

    let mismatch = |expected: String, actual: &str| StorageError::ColumnTypeMismatch {
        column: column_name.to_string(),
        expected,
        actual: actual.to_string(),
    };
    match column {
        SchemaColumnType::Decimal { precision, scale } => {
            if value.is_null() {
                return Ok(Value::Null);
            }
            let expected = format!("DECIMAL({precision},{scale})");
            let (coefficient, value_scale) = match value {
                Value::Decimal(bytes) => unpack_decimal(bytes),
                Value::Int(n) => (*n as i128, 0),
                Value::String(text) => from_decimal_text(text)
                    .and_then(|parsed| parsed.decimal_parts())
                    .ok_or_else(|| mismatch(expected.clone(), "String"))?,
                Value::Float(_) => return Err(mismatch(expected, "Float")),
                other => {
                    return Err(mismatch(expected, &other_type_name(other)));
                }
            };
            let Some((coefficient, scale)) =
                fit_decimal(coefficient, value_scale, *precision, *scale)
            else {
                return Err(mismatch(expected, &value.to_string()));
            };
            Ok(Value::decimal(coefficient, scale))
        }
        SchemaColumnType::Blob => match value {
            Value::Null => Ok(Value::Null),
            Value::Blob(bytes) => Ok(Value::Blob(bytes.clone())),
            other => Err(mismatch("BLOB".to_string(), &other_type_name(other))),
        },
        _ => Ok(value.clone()),
    }
}

fn other_type_name(value: &Value) -> String {
    match value {
        Value::Int(_) => "Int".to_string(),
        Value::String(_) => "String".to_string(),
        Value::Null => "Null".to_string(),
        Value::Float(_) => "Float".to_string(),
        Value::Bool(_) => "Bool".to_string(),
        Value::Date(_) => "Date".to_string(),
        Value::Timestamp(_) => "Timestamp".to_string(),
        Value::Decimal(_) => "Decimal".to_string(),
        Value::Blob(_) => "Blob".to_string(),
    }
}

pub(crate) fn format_blob_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

/// SQL 列类型（M9: 支持 Int/String/Null/Float/Bool；MS13: + Date/Timestamp）
#[derive(Debug, Clone, PartialEq)]
pub enum ColumnType {
    /// 整数类型
    Int,
    /// 字符串类型
    String,
    /// 浮点类型（FLOAT/DOUBLE）
    Float,
    /// 布尔类型（BOOLEAN）
    Bool,
    /// 日期类型（DATE，MS13：自 0001-01-01 起的天数）
    Date,
    /// 时间戳类型（TIMESTAMP，MS13：Unix epoch 微秒，无时区）
    Timestamp,
    /// 精确小数。`precision` 为总位数，`scale` 为小数位数。
    Decimal { precision: u8, scale: u8 },
    /// 字节串。声明不带长度。
    Blob,
}

/// 值类型错误
#[derive(Debug, Clone, PartialEq)]
pub enum ValueError {
    /// 类型不匹配
    TypeMismatch,
    /// 列不存在
    ColumnNotFound(String),
    /// NULL 比较错误
    NullComparison,
}

impl fmt::Display for ValueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ValueError::TypeMismatch => write!(f, "Type mismatch"),
            ValueError::ColumnNotFound(name) => write!(f, "Column not found: {}", name),
            ValueError::NullComparison => write!(f, "Cannot compare NULL values"),
        }
    }
}

impl std::error::Error for ValueError {}

/// SQL 值类型（M4: 仅支持 Int/String/Null）
#[derive(Debug, Clone)]
pub enum Value {
    /// 整数值
    Int(i64),
    /// 字符串值
    String(String),
    /// NULL 值
    Null,
    /// 浮点值（M9: 新增）
    Float(f64),
    /// 布尔值（M9: 新增）
    Bool(bool),
    /// 日期值（MS13: 新增，自 0001-01-01 起的天数）
    Date(i32),
    /// 时间戳值（MS13: 新增，Unix epoch 微秒，无时区）
    Timestamp(i64),
    /// 精确小数。负载是 `u8 scale` 加小端 `i128`。相等比较使用规范形。
    Decimal([u8; 17]),
    /// 原始字节。
    Blob(Vec<u8>),
}

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Value::Int(a), Value::Int(b)) => a == b,
            (Value::String(a), Value::String(b)) => a == b,
            (Value::Null, Value::Null) => true,
            (Value::Float(a), Value::Float(b)) => a == b,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Date(a), Value::Date(b)) => a == b,
            (Value::Timestamp(a), Value::Timestamp(b)) => a == b,
            (Value::Decimal(a), Value::Decimal(b)) => {
                let (ca, sa) = unpack_decimal(a);
                let (cb, sb) = unpack_decimal(b);
                canonical_decimal(ca, sa) == canonical_decimal(cb, sb)
            }
            (Value::Blob(a), Value::Blob(b)) => a == b,
            _ => false,
        }
    }
}

// 手动实现 Eq，因为 f64 不实现 Eq
// 对于 Float，使用 to_bits() 进行相等比较
impl Eq for Value {}

// 手动实现 Hash，因为 f64 不实现 Hash
// 使用 to_bits() 将 f64 转换为 u64 进行哈希
impl Hash for Value {
    fn hash<H: Hasher>(&self, state: &mut H) {
        // 使用 discriminant 区分不同变体
        std::mem::discriminant(self).hash(state);
        match self {
            Value::Int(n) => n.hash(state),
            Value::String(s) => s.hash(state),
            Value::Null => {}                           // Null 没有额外数据
            Value::Float(f) => f.to_bits().hash(state), // 使用位表示进行哈希
            Value::Bool(b) => b.hash(state),
            Value::Date(d) => d.hash(state),
            Value::Timestamp(t) => t.hash(state),
            Value::Decimal(bytes) => {
                let (coefficient, scale) = unpack_decimal(bytes);
                let (coefficient, scale) = canonical_decimal(coefficient, scale);
                coefficient.hash(state);
                scale.hash(state);
            }
            Value::Blob(bytes) => bytes.hash(state),
        }
    }
}

impl Value {
    /// 由系数和小数位数构造 DECIMAL。往返保留传入的 scale，不在这里归一。
    pub fn decimal(coefficient: i128, scale: u8) -> Self {
        Value::Decimal(pack_decimal(coefficient, scale))
    }

    /// 存储形态的系数和 scale。不是规范形。
    pub fn decimal_parts(&self) -> Option<(i128, u8)> {
        match self {
            Value::Decimal(bytes) => Some(unpack_decimal(bytes)),
            _ => None,
        }
    }

    /// 转换为 Key（用于索引查找）
    /// 仅 Int 类型支持，返回其 big-endian 字节表示
    pub fn to_key(&self) -> Option<Key> {
        match self {
            Value::Int(n) => {
                let bytes = n.to_be_bytes();
                Some(Key::new(&bytes))
            }
            Value::String(_) | Value::Null | Value::Float(_) | Value::Bool(_) => None,
            // Date/Timestamp/Decimal/Blob 不可键控。非 Int 主键走数据页。
            Value::Date(_) | Value::Timestamp(_) | Value::Decimal(_) | Value::Blob(_) => None,
        }
    }

    /// 二级索引键。
    ///
    /// `Int` 与 `to_key` 相同。`String` 在完整转义长度不超过 32 字节时入树：
    /// 非零字节原样写入，输入 `00` 写成 `00 FF`，结果末尾追加 `00 00`。
    /// 声明长度不参与判断。其余列类型和 `Null` 返回 `None`。
    pub fn secondary_index_key(
        &self,
        column_type: &crate::storage::page_format::ColumnType,
    ) -> Option<Key> {
        use crate::storage::page_format::ColumnType as SchemaColumnType;
        match column_type {
            SchemaColumnType::Int => self.to_key(),
            SchemaColumnType::String(_) => match self {
                Value::String(text) => fixed32_string_key(text),
                _ => None,
            },
            SchemaColumnType::Float
            | SchemaColumnType::Bool
            | SchemaColumnType::Date
            | SchemaColumnType::Timestamp
            | SchemaColumnType::Decimal { .. }
            | SchemaColumnType::Blob => None,
        }
    }

    /// 检查是否为 NULL
    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    /// 转换为浮点数（支持隐式转换：Int -> Float）
    pub fn as_float(&self) -> Result<f64, ValueError> {
        match self {
            Value::Float(f) => Ok(*f),
            Value::Int(i) => Ok(*i as f64),
            Value::Null => Err(ValueError::NullComparison),
            _ => Err(ValueError::TypeMismatch),
        }
    }

    /// 转换为布尔值（支持隐式转换：Int -> Bool，0 为 false，非 0 为 true）
    pub fn as_bool(&self) -> Result<bool, ValueError> {
        match self {
            Value::Bool(b) => Ok(*b),
            Value::Int(i) => Ok(*i != 0),
            Value::Null => Err(ValueError::NullComparison),
            _ => Err(ValueError::TypeMismatch),
        }
    }

    /// 相等比较（支持跨类型：Int vs Float）
    pub fn equals(&self, other: &Value) -> bool {
        match (self, other) {
            // NULL 比较：只有 NULL == NULL
            (Value::Null, Value::Null) => true,
            (Value::Null, _) | (_, Value::Null) => false,

            // 同类型比较
            (Value::Int(a), Value::Int(b)) => a == b,
            (Value::String(a), Value::String(b)) => a == b,
            (Value::Float(a), Value::Float(b)) => a == b,
            (Value::Bool(a), Value::Bool(b)) => a == b,

            // MS13: 日期族同类型比较（跨族由兜底返回 false）
            (Value::Date(a), Value::Date(b)) => a == b,
            (Value::Timestamp(a), Value::Timestamp(b)) => a == b,
            (Value::Decimal(a), Value::Decimal(b)) => {
                let (ca, sa) = unpack_decimal(a);
                let (cb, sb) = unpack_decimal(b);
                canonical_decimal(ca, sa) == canonical_decimal(cb, sb)
            }
            (Value::Blob(a), Value::Blob(b)) => a == b,

            // 跨类型比较：Int vs Float（隐式转换）
            (Value::Int(a), Value::Float(b)) => (*a as f64) == *b,
            (Value::Float(a), Value::Int(b)) => *a == (*b as f64),

            // 不兼容类型比较
            _ => false,
        }
    }

    /// 大于比较（支持跨类型：Int vs Float）
    pub fn gt(&self, other: &Value) -> Result<bool, ValueError> {
        match (self, other) {
            (Value::Null, _) | (_, Value::Null) => Err(ValueError::NullComparison),

            // 同类型比较
            (Value::Int(a), Value::Int(b)) => Ok(a > b),
            (Value::String(a), Value::String(b)) => Ok(a > b),
            (Value::Float(a), Value::Float(b)) => Ok(a > b),
            (Value::Bool(a), Value::Bool(b)) => Ok(a > b),

            // MS13: 日期族同类型时间序比较
            (Value::Date(a), Value::Date(b)) => Ok(a > b),
            (Value::Timestamp(a), Value::Timestamp(b)) => Ok(a > b),
            (Value::Decimal(a), Value::Decimal(b)) => {
                let (ca, sa) = unpack_decimal(a);
                let (cb, sb) = unpack_decimal(b);
                Ok(cmp_decimal(ca, sa, cb, sb) == Ordering::Greater)
            }
            (Value::Blob(a), Value::Blob(b)) => Ok(a > b),

            // 跨类型比较：Int vs Float
            (Value::Int(a), Value::Float(b)) => Ok((*a as f64) > *b),
            (Value::Float(a), Value::Int(b)) => Ok(*a > (*b as f64)),

            // 不兼容类型
            _ => Err(ValueError::TypeMismatch),
        }
    }

    /// 小于比较（支持跨类型：Int vs Float）
    pub fn lt(&self, other: &Value) -> Result<bool, ValueError> {
        match (self, other) {
            (Value::Null, _) | (_, Value::Null) => Err(ValueError::NullComparison),

            // 同类型比较
            (Value::Int(a), Value::Int(b)) => Ok(a < b),
            (Value::String(a), Value::String(b)) => Ok(a < b),
            (Value::Float(a), Value::Float(b)) => Ok(a < b),
            (Value::Bool(a), Value::Bool(b)) => Ok(a < b),

            // MS13: 日期族同类型时间序比较
            (Value::Date(a), Value::Date(b)) => Ok(a < b),
            (Value::Timestamp(a), Value::Timestamp(b)) => Ok(a < b),
            (Value::Decimal(a), Value::Decimal(b)) => {
                let (ca, sa) = unpack_decimal(a);
                let (cb, sb) = unpack_decimal(b);
                Ok(cmp_decimal(ca, sa, cb, sb) == Ordering::Less)
            }
            (Value::Blob(a), Value::Blob(b)) => Ok(a < b),

            // 跨类型比较：Int vs Float
            (Value::Int(a), Value::Float(b)) => Ok((*a as f64) < *b),
            (Value::Float(a), Value::Int(b)) => Ok(*a < (*b as f64)),

            // 不兼容类型
            _ => Err(ValueError::TypeMismatch),
        }
    }

    /// 大于等于比较（支持跨类型：Int vs Float）
    pub fn ge(&self, other: &Value) -> Result<bool, ValueError> {
        match (self, other) {
            (Value::Null, _) | (_, Value::Null) => Err(ValueError::NullComparison),

            // 同类型比较
            (Value::Int(a), Value::Int(b)) => Ok(a >= b),
            (Value::String(a), Value::String(b)) => Ok(a >= b),
            (Value::Float(a), Value::Float(b)) => Ok(a >= b),
            (Value::Bool(a), Value::Bool(b)) => Ok(a >= b),

            // MS13: 日期族同类型时间序比较
            (Value::Date(a), Value::Date(b)) => Ok(a >= b),
            (Value::Timestamp(a), Value::Timestamp(b)) => Ok(a >= b),
            (Value::Decimal(a), Value::Decimal(b)) => {
                let (ca, sa) = unpack_decimal(a);
                let (cb, sb) = unpack_decimal(b);
                Ok(cmp_decimal(ca, sa, cb, sb) != Ordering::Less)
            }
            (Value::Blob(a), Value::Blob(b)) => Ok(a >= b),

            // 跨类型比较：Int vs Float
            (Value::Int(a), Value::Float(b)) => Ok((*a as f64) >= *b),
            (Value::Float(a), Value::Int(b)) => Ok(*a >= (*b as f64)),

            // 不兼容类型
            _ => Err(ValueError::TypeMismatch),
        }
    }

    /// 小于等于比较（支持跨类型：Int vs Float）
    pub fn le(&self, other: &Value) -> Result<bool, ValueError> {
        match (self, other) {
            (Value::Null, _) | (_, Value::Null) => Err(ValueError::NullComparison),

            // 同类型比较
            (Value::Int(a), Value::Int(b)) => Ok(a <= b),
            (Value::String(a), Value::String(b)) => Ok(a <= b),
            (Value::Float(a), Value::Float(b)) => Ok(a <= b),
            (Value::Bool(a), Value::Bool(b)) => Ok(a <= b),

            // MS13: 日期族同类型时间序比较
            (Value::Date(a), Value::Date(b)) => Ok(a <= b),
            (Value::Timestamp(a), Value::Timestamp(b)) => Ok(a <= b),
            (Value::Decimal(a), Value::Decimal(b)) => {
                let (ca, sa) = unpack_decimal(a);
                let (cb, sb) = unpack_decimal(b);
                Ok(cmp_decimal(ca, sa, cb, sb) != Ordering::Greater)
            }
            (Value::Blob(a), Value::Blob(b)) => Ok(a <= b),

            // 跨类型比较：Int vs Float
            (Value::Int(a), Value::Float(b)) => Ok((*a as f64) <= *b),
            (Value::Float(a), Value::Int(b)) => Ok(*a <= (*b as f64)),

            // 不兼容类型
            _ => Err(ValueError::TypeMismatch),
        }
    }

    /// Addition (for SUM/AVG aggregation)
    pub fn add(&self, other: &Value) -> Value {
        match (self, other) {
            (Value::Int(a), Value::Int(b)) => Value::Int(a + b),
            (Value::Float(a), Value::Float(b)) => Value::Float(a + b),
            (Value::Int(a), Value::Float(b)) => Value::Float(*a as f64 + b),
            (Value::Float(a), Value::Int(b)) => Value::Float(a + *b as f64),
            _ => Value::Null,
        }
    }

    /// Simple less-than comparison returning bool (for MIN/MAX aggregation)
    /// NOTE: This is different from the existing `lt()` which returns Result<bool, ValueError>
    pub fn lt_agg(&self, other: &Value) -> bool {
        match (self, other) {
            (Value::Int(a), Value::Int(b)) => a < b,
            (Value::Float(a), Value::Float(b)) => a < b,
            (Value::Int(a), Value::Float(b)) => (*a as f64) < *b,
            (Value::Float(a), Value::Int(b)) => *a < (*b as f64),
            (Value::String(a), Value::String(b)) => a < b,
            // MS13: 日期族同类型 MIN/MAX 比较（跨族 false 兜底不变）
            (Value::Date(a), Value::Date(b)) => a < b,
            (Value::Timestamp(a), Value::Timestamp(b)) => a < b,
            (Value::Decimal(a), Value::Decimal(b)) => {
                let (ca, sa) = unpack_decimal(a);
                let (cb, sb) = unpack_decimal(b);
                cmp_decimal(ca, sa, cb, sb) == Ordering::Less
            }
            (Value::Blob(a), Value::Blob(b)) => a < b,
            _ => false,
        }
    }

    /// Division (for AVG aggregation)
    pub fn div(&self, other: &Value) -> Value {
        match (self, other) {
            (Value::Int(a), Value::Int(b)) if *b != 0 => Value::Int(a / b),
            (Value::Float(a), Value::Float(b)) if *b != 0.0 => Value::Float(a / b),
            (Value::Int(a), Value::Float(b)) if *b != 0.0 => Value::Float(*a as f64 / b),
            (Value::Float(a), Value::Int(b)) if *b != 0 => Value::Float(a / *b as f64),
            _ => Value::Null,
        }
    }

    /// Borrowed view — `String(s)` → `Text(s.as_str())` borrows s's heap.
    /// Other variants are zero-allocation conversions.
    pub fn as_value_ref(&self) -> ValueRef<'_> {
        match self {
            Value::Int(n) => ValueRef::Int(*n),
            Value::String(s) => ValueRef::Text(s.as_str()),
            Value::Null => ValueRef::Null,
            Value::Float(f) => ValueRef::Float(*f),
            Value::Bool(b) => ValueRef::Bool(*b),
            Value::Date(d) => ValueRef::Date(*d),
            Value::Timestamp(t) => ValueRef::Timestamp(*t),
            Value::Decimal(bytes) => ValueRef::Decimal(bytes),
            Value::Blob(bytes) => ValueRef::Blob(bytes),
        }
    }

    /// 按世代派生二级索引键。
    ///
    /// 世代 0 只接受恰好一列，字节与 [`Self::secondary_index_key`] 相同。
    /// 世代 1 按列序拼接：整数是首字节异或 `0x80` 的大端 8 字节，字符串是
    /// 现有转义且不含键级填零。总长超过 32 字节、NULL、列数不配对或不支持的类型返回 `None`。
    /// MS66 Iter003：世代 2 转发哈希派生形态（D1/D2，含非 INT 键列与超容量
    /// 值共用；NULL 与 NaN 分量经 [`Self::derive_hashed_index_key`] 返回
    /// `None`），与 [`Self::derive_index_key`] 的含非 INT 分支同型。
    pub fn derive_secondary_index_key(
        columns: &[crate::storage::page_format::ColumnType],
        values: &[Value],
        generation: u8,
    ) -> Option<Key> {
        if generation == 0 {
            if columns.len() != 1 || values.len() != 1 {
                return None;
            }
            return values[0].secondary_index_key(&columns[0]);
        }
        if generation == 2 {
            return Self::derive_hashed_index_key(columns, values);
        }
        if generation != 1 || columns.len() != values.len() || columns.is_empty() {
            return None;
        }
        let mut encoded = Vec::new();
        for (column, value) in columns.iter().zip(values.iter()) {
            append_ordered_component(&mut encoded, column, value)?;
        }
        Some(Key::new(&encoded))
    }

    /// MS66 D1：统一索引键派生入口——按索引键列类型集合决定形态。
    ///
    /// 全部键列为 `Int`：字节与既有编码逐字节一致（单列是 `to_key` 的 8 字节
    /// 大端；多列是世代 1 的翻转符号位有序分量拼接）。含任一非 INT 键列：
    /// 32 字节派生键 = 1 字节形状标签 + 15 字节保留 + FNV-1a 128 位哈希
    /// （D2，哈希输入按列序拼接「1 字节类型标签 + 4 字节长度 + D3 规范字节」，
    /// 不保序）。任一分量 NULL、列数不配对、空列清单或 NaN 分量（规范字节
    /// 为 `None`）返回 `None`——NULL 保持无键行语义，NaN 由写路径点名拒绝。
    pub fn derive_index_key(
        columns: &[crate::storage::page_format::ColumnType],
        values: &[Value],
    ) -> Option<Key> {
        use crate::storage::page_format::ColumnType as SchemaColumnType;
        if columns.is_empty() || columns.len() != values.len() {
            return None;
        }
        if columns.iter().all(|column| {
            matches!(column, SchemaColumnType::Int)
        }) {
            // 全 INT 键列：既有编码逐字节承载。
            if columns.len() == 1 {
                return values[0].to_key();
            }
            // MS66 Iter002（Gate 3 自检修复）：组合键的有序形态每列 8 字节，
            // 32 字节键容量放不下 5 列及以上。越容量时改走哈希形态（与含非
            // INT 键列同一形态）——返回 None 会被写路径当成 NULL 豁免，组合
            // UNIQUE 将静默失效（声明了却不生效）。
            if values.iter().all(|value| matches!(value, Value::Int(_))) {
                if columns.len() * 8 <= MAX_KEY_LEN {
            let mut encoded = Vec::new();
            for (column, value) in columns.iter().zip(values.iter()) {
                append_ordered_component(&mut encoded, column, value)?;
            }
            return Some(Key::new(&encoded));
        }
                return Self::derive_hashed_index_key(columns, values);
            }
            // 值与列声明类型不符 → 不可派生（键位门先于本函数点名拒绝）。
            return None;
        }
        Self::derive_hashed_index_key(columns, values)
    }

    /// MS66（D1/D3）：哈希派生形态——带标签分量拼接后整体哈希。含非 INT 键列
    /// 的索引与越出 32 字节容量的全 INT 组合键共用本形态（单一哈希形态覆盖
    /// 全部类型、无容量上限，核验路径统一）。
    fn derive_hashed_index_key(
        columns: &[crate::storage::page_format::ColumnType],
        values: &[Value],
    ) -> Option<Key> {
        let mut input = Vec::new();
        for (column, value) in columns.iter().zip(values.iter()) {
            if value.is_null() {
                return None;
            }
            let bytes = canonical_key_bytes(value)?;
            input.push(key_type_tag(column));
            input.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
            input.extend_from_slice(&bytes);
        }
        let mut key_bytes = [0u8; MAX_KEY_LEN];
        key_bytes[0] = HASHED_KEY_LABEL;
        key_bytes[16..].copy_from_slice(&fnv1a128(&input).to_be_bytes());
        Some(Key::new(&key_bytes))
    }

    /// 由前缀约束计算世代 1 的范围哨兵。
    ///
    /// 除最后一列外必须是等值。最后一列可以是等值，或带包含标记的上下界。
    /// 前缀长于索引、类型不匹配、NULL、空范围或编码放不下时返回 `None`。
    pub fn secondary_range_bounds(
        index_columns: &[crate::storage::page_format::ColumnType],
        prefix_bounds: &[IndexColumnBound],
    ) -> Option<SecondaryRangeBounds> {
        if prefix_bounds.is_empty() || prefix_bounds.len() > index_columns.len() {
            return None;
        }
        let last = prefix_bounds.len() - 1;
        for bound in &prefix_bounds[..last] {
            if !matches!(bound, IndexColumnBound::Eq(_)) {
                return None;
            }
        }

        let trailing_range = match &prefix_bounds[last] {
            IndexColumnBound::Eq(_) => None,
            IndexColumnBound::Range { lower, upper } => {
                if lower.is_none() && upper.is_none() {
                    return None;
                }
                Some((lower.as_ref(), upper.as_ref()))
            }
        };

        let equality_len = if trailing_range.is_some() {
            last
        } else {
            prefix_bounds.len()
        };
        let mut equality_prefix = Vec::new();
        for (bound, column) in prefix_bounds[..equality_len]
            .iter()
            .zip(index_columns.iter())
        {
            let IndexColumnBound::Eq(value) = bound else {
                return None;
            };
            append_ordered_component(&mut equality_prefix, column, value)?;
        }

        if let Some((lower, upper)) = trailing_range {
            let column = &index_columns[last];
            let lower_sentinel = if let Some(end) = lower {
                let mut prefix = equality_prefix.clone();
                append_ordered_component(&mut prefix, column, &end.value)?;
                Some(range_sentinel(&prefix, end.inclusive, true))
            } else if !equality_prefix.is_empty() {
                Some(range_sentinel(&equality_prefix, true, true))
            } else {
                None
            };
            let upper_sentinel = if let Some(end) = upper {
                let mut prefix = equality_prefix.clone();
                append_ordered_component(&mut prefix, column, &end.value)?;
                Some(range_sentinel(&prefix, end.inclusive, false))
            } else if !equality_prefix.is_empty() {
                Some(range_sentinel(&equality_prefix, true, false))
            } else {
                None
            };
            if lower_sentinel.is_none() && upper_sentinel.is_none() {
                return None;
            }
            return Some(SecondaryRangeBounds {
                lower: lower_sentinel,
                upper: upper_sentinel,
            });
        }

        if equality_prefix.is_empty() {
            return None;
        }
        Some(SecondaryRangeBounds {
            lower: Some(range_sentinel(&equality_prefix, true, true)),
            upper: Some(range_sentinel(&equality_prefix, true, false)),
        })
    }
}

/// 一列范围端点。`inclusive` 为真时端点包含该值。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundMark {
    pub value: Value,
    pub inclusive: bool,
}

/// 前缀中的一列约束。范围只允许出现在前缀最后一列。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IndexColumnBound {
    Eq(Value),
    Range {
        lower: Option<BoundMark>,
        upper: Option<BoundMark>,
    },
}

/// 比较用的范围端点。`inclusive` 为真时下界是大于等于、上界是小于等于。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RangeSentinel {
    pub key: Key,
    pub inclusive: bool,
}

/// 世代 1 范围扫描的下界和上界。缺席的一侧表示该方向没有约束。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecondaryRangeBounds {
    pub lower: Option<RangeSentinel>,
    pub upper: Option<RangeSentinel>,
}

/// 把字符串编成现有转义字节，不含键级填零。超长时返回 `None`，不截断。
fn encode_string_bytes(text: &str) -> Option<Vec<u8>> {
    let raw = text.as_bytes();
    // 每个输入字节至少占 1 字节，再加结尾 `00 00`。超过 30 字节的原文不可能入树。
    if raw.len() > MAX_KEY_LEN - 2 {
        return None;
    }
    let mut encoded = Vec::with_capacity(raw.len().saturating_add(2));
    for byte in raw {
        if *byte == 0 {
            encoded.push(0x00);
            encoded.push(0xFF);
        } else {
            encoded.push(*byte);
        }
        if encoded.len() > MAX_KEY_LEN {
            return None;
        }
    }
    encoded.push(0x00);
    encoded.push(0x00);
    if encoded.len() > MAX_KEY_LEN {
        None
    } else {
        Some(encoded)
    }
}

/// 把字符串编成可放进现有 32 字节键的字节。超长时返回 `None`，不截断。
fn fixed32_string_key(text: &str) -> Option<Key> {
    encode_string_bytes(text).map(|encoded| Key::new(&encoded))
}

fn encode_ordered_component(
    column: &crate::storage::page_format::ColumnType,
    value: &Value,
) -> Option<Vec<u8>> {
    use crate::storage::page_format::ColumnType as SchemaColumnType;
    match (column, value) {
        (SchemaColumnType::Int, Value::Int(n)) => {
            let mut bytes = n.to_be_bytes();
            bytes[0] ^= 0x80;
            Some(bytes.to_vec())
        }
        (SchemaColumnType::String(_), Value::String(text)) => encode_string_bytes(text),
        _ => None,
    }
}

fn append_ordered_component(
    buf: &mut Vec<u8>,
    column: &crate::storage::page_format::ColumnType,
    value: &Value,
) -> Option<()> {
    let part = encode_ordered_component(column, value)?;
    if buf.len() + part.len() > MAX_KEY_LEN {
        return None;
    }
    buf.extend(part);
    Some(())
}

// MS66 D1/D2/D3：哈希派生键基座。
//
// 形状标签只区分「哈希派生形态」；全 INT 键列不进本形态，键内无标签字节。
// 类型标签只进哈希输入（区分同字节不同类型的分量），不进键字节。
pub(crate) const HASHED_KEY_LABEL: u8 = 0x01;

const FNV1A128_OFFSET_BASIS: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
// 已发布的 FNV-1a 128 位素数：2^88 + 2^8 + 0x3b。
const FNV1A128_PRIME: u128 = (1u128 << 88) + (1u128 << 8) + 0x3b;

/// MS66 D2：FNV-1a 128 位——键字节随库持久，算法与常量跨版本稳定，
/// 由固定向量单元测试锁定；不用 `DefaultHasher`（不保证跨版本稳定）。
fn fnv1a128(bytes: &[u8]) -> u128 {
    let mut hash = FNV1A128_OFFSET_BASIS;
    for byte in bytes {
        hash ^= u128::from(*byte);
        hash = hash.wrapping_mul(FNV1A128_PRIME);
    }
    hash
}

/// 哈希输入的类型标签（值只要求彼此可区分，不出现在键字节里）。
fn key_type_tag(column: &crate::storage::page_format::ColumnType) -> u8 {
    use crate::storage::page_format::ColumnType as SchemaColumnType;
    match column {
        SchemaColumnType::Int => 1,
        SchemaColumnType::String(_) => 2,
        SchemaColumnType::Float => 3,
        SchemaColumnType::Bool => 4,
        SchemaColumnType::Date => 5,
        SchemaColumnType::Timestamp => 6,
        SchemaColumnType::Decimal { .. } => 7,
        SchemaColumnType::Blob => 8,
    }
}

/// MS66 D3：规范字节——键相等性严格等于 `Value::equals` 的哈希输入映像。
/// TEXT 取 UTF-8 字节、BLOB 取原始字节、Date i32 大端、Timestamp i64 大端、
/// Bool 1 字节、Float 取 `-0.0` 归一 `+0.0` 后的位模式大端（NaN 返回
/// `None`）、DECIMAL 取 `canonical_decimal` 后系数 i128 大端加 scale 1 字节、
/// Int 取 i64 大端。NULL 返回 `None`（派生入口先裁决 NULL，此处防御兜底）。
pub(crate) fn canonical_key_bytes(value: &Value) -> Option<Vec<u8>> {
    let bytes = match value {
        Value::Int(n) => n.to_be_bytes().to_vec(),
        Value::String(text) => text.as_bytes().to_vec(),
        Value::Float(f) => {
            if f.is_nan() {
                return None;
            }
            // `-0.0 == 0.0` 为真，据此归一；NaN 已排除。
            let normalized = if *f == 0.0 { 0.0f64 } else { *f };
            normalized.to_bits().to_be_bytes().to_vec()
        }
        Value::Bool(b) => vec![u8::from(*b)],
        Value::Date(d) => d.to_be_bytes().to_vec(),
        Value::Timestamp(t) => t.to_be_bytes().to_vec(),
        Value::Decimal(payload) => {
            let (coefficient, scale) = unpack_decimal(payload);
            let (coefficient, scale) = canonical_decimal(coefficient, scale);
            let mut bytes = coefficient.to_be_bytes().to_vec();
            bytes.push(scale);
            bytes
        }
        Value::Blob(payload) => payload.clone(),
        Value::Null => return None,
    };
    Some(bytes)
}

/// MS66 D4：核验原语——按 `Value::equals` 逐列比对，长度不同即不匹配。
/// 等值命中与唯一性判定共用：键只定位候选，行值比对裁决相等。
pub(crate) fn key_columns_match(stored: &[Value], probe: &[Value]) -> bool {
    stored.len() == probe.len()
        && stored
            .iter()
            .zip(probe.iter())
            .all(|(stored_value, probe_value)| stored_value.equals(probe_value))
}

/// 包含下界和不包含上界补零；不包含下界和包含上界补 `FF`。
/// 前缀已经是 32 字节时补不进去，哨兵就是这 32 字节本身。
fn range_sentinel(prefix: &[u8], inclusive: bool, is_lower: bool) -> RangeSentinel {
    let fill_ff = if is_lower { !inclusive } else { inclusive };
    let key = if fill_ff {
        let mut bytes = [0u8; MAX_KEY_LEN];
        bytes[..prefix.len()].copy_from_slice(prefix);
        for byte in &mut bytes[prefix.len()..] {
            *byte = 0xFF;
        }
        Key::new(&bytes)
    } else {
        Key::new(prefix)
    };
    RangeSentinel { key, inclusive }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Int(n) => write!(f, "{}", n),
            Value::String(s) => write!(f, "'{}'", s),
            Value::Null => write!(f, "NULL"),
            Value::Float(n) => write!(f, "{}", n),
            Value::Bool(b) => write!(f, "{}", b),
            // MS13: DA5 显示格式（日期族不带引号）
            Value::Date(d) => write!(f, "{}", super::datetime::format_date(*d)),
            Value::Timestamp(t) => write!(f, "{}", super::datetime::format_timestamp(*t)),
            Value::Decimal(bytes) => {
                let (coefficient, scale) = unpack_decimal(bytes);
                write!(f, "{}", format_decimal(coefficient, scale))
            }
            Value::Blob(bytes) => write!(f, "{}", format_blob_hex(bytes)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::hash_map::DefaultHasher;

    #[test]
    fn datetime_equality_is_strict_same_type() {
        assert!(Value::Date(100).equals(&Value::Date(100)));
        assert!(!Value::Date(100).equals(&Value::Date(101)));
        // 跨族：日期 vs 数值/字符串/时间戳一律 false（比较严格）
        assert!(!Value::Date(100).equals(&Value::Int(100)));
        assert!(!Value::Date(100).equals(&Value::String("2024-01-15".into())));
        assert!(!Value::Timestamp(0).equals(&Value::Date(0)));
    }

    #[test]
    fn datetime_ordering_is_time_order() {
        let a = Value::Date(100);
        let b = Value::Date(200);
        assert_eq!(a.lt(&b), Ok(true));
        assert_eq!(a.gt(&b), Ok(false));
        assert_eq!(a.ge(&b), Ok(false));
        assert_eq!(a.le(&b), Ok(true));
        let t1 = Value::Timestamp(1_000);
        let t2 = Value::Timestamp(2_000);
        assert_eq!(t1.lt(&t2), Ok(true));
        assert_eq!(t2.gt(&t1), Ok(true));
    }

    #[test]
    fn datetime_cross_type_ordering_is_type_error() {
        assert_eq!(
            Value::Date(0).lt(&Value::Int(0)),
            Err(ValueError::TypeMismatch)
        );
        assert_eq!(
            Value::Date(0).gt(&Value::String("x".into())),
            Err(ValueError::TypeMismatch)
        );
        assert_eq!(
            Value::Timestamp(0).lt(&Value::Date(0)),
            Err(ValueError::TypeMismatch)
        );
        assert_eq!(
            Value::Date(0).lt(&Value::Null),
            Err(ValueError::NullComparison)
        );
    }

    #[test]
    fn datetime_hash_and_display() {
        // Hash 可用且区分变体
        let mut h1 = DefaultHasher::new();
        Value::Date(5).hash(&mut h1);
        let mut h2 = DefaultHasher::new();
        Value::Date(5).hash(&mut h2);
        assert_eq!(h1.finish(), h2.finish());
        let mut h3 = DefaultHasher::new();
        Value::Timestamp(5).hash(&mut h3);
        assert_ne!(h1.finish(), h3.finish());
        // Display = DA5 格式（日期族无引号，区别于 String 的引号惯例）
        assert_eq!(Value::Date(0).to_string(), "0001-01-01");
        assert_eq!(
            Value::Timestamp(1_234_567).to_string(),
            "1970-01-01 00:00:01.234567"
        );
    }

    #[test]
    fn datetime_not_keyable_and_ref_roundtrip() {
        assert_eq!(Value::Date(10).to_key(), None);
        assert_eq!(Value::Timestamp(10).to_key(), None);
        assert_eq!(Value::Date(10).as_value_ref(), ValueRef::Date(10));
        assert_eq!(ValueRef::Timestamp(10).to_value(), Value::Timestamp(10));
        assert_eq!(Value::Date(3).as_value_ref().to_value(), Value::Date(3));
    }

    #[test]
    fn datetime_agg_semantics_preserved() {
        // MIN/MAX 经 lt_agg：同型可比，跨族 false 兜底
        assert!(Value::Date(1).lt_agg(&Value::Date(2)));
        assert!(!Value::Date(2).lt_agg(&Value::Date(1)));
        assert!(Value::Timestamp(1).lt_agg(&Value::Timestamp(2)));
        assert!(!Value::Date(1).lt_agg(&Value::Timestamp(1)));
        // SUM/AVG 经 add/div：保持 Null 兜底（不误加）
        assert_eq!(Value::Date(1).add(&Value::Date(1)), Value::Null);
        assert_eq!(Value::Timestamp(1).div(&Value::Int(2)), Value::Null);
    }

    #[test]
    fn secondary_index_key_preserves_int_bytes() {
        use crate::storage::page_format::ColumnType as SchemaColumnType;
        let int_col = SchemaColumnType::Int;
        for n in [0i64, -1, i64::MIN, i64::MAX] {
            let value = Value::Int(n);
            let derived = value
                .secondary_index_key(&int_col)
                .unwrap_or_else(|| panic!("{n} must produce a key"));
            let direct = value
                .to_key()
                .unwrap_or_else(|| panic!("{n} must be keyable"));
            assert_eq!(derived.as_bytes(), direct.as_bytes());
        }
        assert!(Value::Null.secondary_index_key(&int_col).is_none());
        assert!(Value::String("1".into())
            .secondary_index_key(&int_col)
            .is_none());
    }

    #[test]
    fn string_secondary_key_preserves_full_value_within_32() {
        use crate::storage::page_format::ColumnType as SchemaColumnType;

        fn key_of(text: &str, declared: u16) -> Option<crate::storage::page_format::Key> {
            Value::String(text.to_string()).secondary_index_key(&SchemaColumnType::String(declared))
        }

        let empty = key_of("", 8).expect("empty string fits");
        assert_eq!(empty.as_bytes(), &[0x00, 0x00]);

        let letter = key_of("a", 1).expect("declared length does not reject the key");
        assert_eq!(letter.as_bytes(), &[0x61, 0x00, 0x00]);

        let nul = key_of("\0", 8).expect("embedded NUL fits");
        assert_eq!(nul.as_bytes(), &[0x00, 0xFF, 0x00, 0x00]);

        let prefix_a = key_of("prefix-a", 64).expect("shared prefix a");
        let prefix_b = key_of("prefix-b", 64).expect("shared prefix b");
        assert!(prefix_a.full_data() < prefix_b.full_data());

        let utf8 = key_of("你好", 64).expect("multibyte UTF-8 fits");
        assert_eq!(
            utf8.as_bytes(),
            &[0xE4, 0xBD, 0xA0, 0xE5, 0xA5, 0xBD, 0x00, 0x00]
        );

        let trailing = key_of("ab\0", 64).expect("trailing zero byte fits");
        assert_eq!(trailing.as_bytes(), &[0x61, 0x62, 0x00, 0xFF, 0x00, 0x00]);

        let thirty = "c".repeat(30);
        let fitted = key_of(&thirty, 1).expect("30 non-zero bytes fit");
        assert_eq!(fitted.as_bytes().len(), 32);
        assert!(fitted.as_bytes()[..30].iter().all(|byte| *byte == b'c'));
        assert_eq!(&fitted.as_bytes()[30..], &[0x00, 0x00]);

        let distinct = [
            empty.full_data(),
            letter.full_data(),
            nul.full_data(),
            prefix_a.full_data(),
            prefix_b.full_data(),
            utf8.full_data(),
            trailing.full_data(),
            fitted.full_data(),
        ];
        for (i, left) in distinct.iter().enumerate() {
            for right in distinct.iter().skip(i + 1) {
                assert_ne!(left, right);
            }
        }

        assert!(key_of(&"d".repeat(31), 255).is_none());
        assert!(Value::Null
            .secondary_index_key(&SchemaColumnType::String(8))
            .is_none());
        assert!(Value::Int(1)
            .secondary_index_key(&SchemaColumnType::String(8))
            .is_none());
        assert!(Value::String("a".into())
            .secondary_index_key(&SchemaColumnType::Float)
            .is_none());
    }

    fn derive_ints(values: &[i64], generation: u8) -> Option<Key> {
        use crate::storage::page_format::ColumnType as SchemaColumnType;
        let columns = vec![SchemaColumnType::Int; values.len()];
        let stored: Vec<Value> = values.iter().copied().map(Value::Int).collect();
        Value::derive_secondary_index_key(&columns, &stored, generation)
    }

    fn eq_int(value: i64) -> IndexColumnBound {
        IndexColumnBound::Eq(Value::Int(value))
    }

    fn lower_int(value: i64, inclusive: bool) -> IndexColumnBound {
        IndexColumnBound::Range {
            lower: Some(BoundMark {
                value: Value::Int(value),
                inclusive,
            }),
            upper: None,
        }
    }

    fn upper_int(value: i64, inclusive: bool) -> IndexColumnBound {
        IndexColumnBound::Range {
            lower: None,
            upper: Some(BoundMark {
                value: Value::Int(value),
                inclusive,
            }),
        }
    }

    fn key_satisfies(key: &Key, bounds: &SecondaryRangeBounds) -> bool {
        if let Some(lower) = &bounds.lower {
            let ordering = key.cmp(&lower.key);
            let matches = if lower.inclusive {
                ordering != std::cmp::Ordering::Less
            } else {
                ordering == std::cmp::Ordering::Greater
            };
            if !matches {
                return false;
            }
        }
        if let Some(upper) = &bounds.upper {
            let ordering = key.cmp(&upper.key);
            let matches = if upper.inclusive {
                ordering != std::cmp::Ordering::Greater
            } else {
                ordering == std::cmp::Ordering::Less
            };
            if !matches {
                return false;
            }
        }
        true
    }

    #[test]
    fn ordered_int_key_matches_signed_order() {
        use crate::storage::page_format::ColumnType as SchemaColumnType;
        let keys: Vec<Key> = [i64::MIN, -1, 0, 1, i64::MAX]
            .into_iter()
            .map(|n| {
                derive_ints(&[n], 1).unwrap_or_else(|| panic!("{n} must produce an ordered key"))
            })
            .collect();
        for pair in keys.windows(2) {
            assert!(
                pair[0] < pair[1],
                "signed order must be MIN < -1 < 0 < 1 < MAX"
            );
        }
        let column = SchemaColumnType::Int;
        for n in [i64::MIN, -1, 0, 1, i64::MAX] {
            let legacy = Value::Int(n)
                .secondary_index_key(&column)
                .unwrap_or_else(|| panic!("{n} legacy key"));
            let ordered = derive_ints(&[n], 1).unwrap();
            assert_eq!(ordered.as_bytes().len(), 8);
            assert_eq!(ordered.as_bytes()[0], legacy.as_bytes()[0] ^ 0x80);
            assert_eq!(&ordered.as_bytes()[1..], &legacy.as_bytes()[1..]);
        }
        assert!(derive_ints_typed(&[SchemaColumnType::Int], &[Value::Null], 1).is_none());
        assert!(derive_ints_typed(&[SchemaColumnType::Float], &[Value::Float(1.0)], 1).is_none());
        assert!(derive_ints_typed(&[SchemaColumnType::Bool], &[Value::Bool(true)], 1).is_none());
        assert!(derive_ints_typed(&[SchemaColumnType::Date], &[Value::Date(1)], 1).is_none());
        assert!(
            derive_ints_typed(&[SchemaColumnType::Timestamp], &[Value::Timestamp(1)], 1).is_none()
        );
    }

    fn derive_ints_typed(
        columns: &[crate::storage::page_format::ColumnType],
        values: &[Value],
        generation: u8,
    ) -> Option<Key> {
        Value::derive_secondary_index_key(columns, values, generation)
    }

    #[test]
    fn composite_key_orders_prefix_before_next_int() {
        use crate::storage::page_format::ColumnType as SchemaColumnType;
        let low = derive_ints(&[1, i64::MAX], 1).expect("(1, MAX)");
        let high = derive_ints(&[2, i64::MIN], 1).expect("(2, MIN)");
        assert!(low < high);
        assert_ne!(low, high);
        assert_ne!(
            derive_ints(&[1, 0], 1).expect("(1, 0)"),
            derive_ints(&[1], 1).expect("(1)")
        );
        let mixed = derive_ints_typed(
            &[SchemaColumnType::Int, SchemaColumnType::String(8)],
            &[Value::Int(1), Value::String("a".into())],
            1,
        )
        .expect("int + string fits");
        assert_eq!(
            mixed.as_bytes(),
            &[0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x61, 0x00, 0x00]
        );
    }

    #[test]
    fn composite_key_is_none_when_encoding_exceeds_32() {
        use crate::storage::page_format::ColumnType as SchemaColumnType;
        assert!(derive_ints(&[1, 2, 3, 4, 5], 1).is_none());
        let too_long = "x".repeat(23);
        assert!(derive_ints_typed(
            &[SchemaColumnType::Int, SchemaColumnType::String(64)],
            &[Value::Int(1), Value::String(too_long)],
            1,
        )
        .is_none());
        let fitted = "y".repeat(22);
        let key = derive_ints_typed(
            &[SchemaColumnType::Int, SchemaColumnType::String(64)],
            &[Value::Int(1), Value::String(fitted)],
            1,
        )
        .expect("8 + 22 + terminator fits in 32");
        assert_eq!(key.len(), 32);
        assert!(derive_ints_typed(
            &[SchemaColumnType::Int, SchemaColumnType::Int],
            &[Value::Int(1)],
            1,
        )
        .is_none());
        assert!(
            derive_ints_typed(&[SchemaColumnType::Int], &[Value::String("1".into())], 1).is_none()
        );
    }

    #[test]
    fn legacy_single_column_derivation_matches_secondary_index_key() {
        use crate::storage::page_format::ColumnType as SchemaColumnType;
        for n in [0i64, -1, 1, i64::MIN, i64::MAX] {
            let derived = derive_ints(&[n], 0).unwrap_or_else(|| panic!("{n} generation 0"));
            let legacy = Value::Int(n)
                .secondary_index_key(&SchemaColumnType::Int)
                .unwrap();
            assert_eq!(derived.as_bytes(), legacy.as_bytes());
        }
        let text = "a\0b";
        let derived = derive_ints_typed(
            &[SchemaColumnType::String(8)],
            &[Value::String(text.into())],
            0,
        )
        .expect("generation 0 string");
        let legacy = Value::String(text.into())
            .secondary_index_key(&SchemaColumnType::String(8))
            .unwrap();
        assert_eq!(derived.as_bytes(), legacy.as_bytes());
        assert!(derive_ints(&[1, 2], 0).is_none());
        assert!(derive_ints(&[], 0).is_none());
        assert!(derive_ints_typed(&[SchemaColumnType::Int], &[Value::Null], 0).is_none());
    }

    #[test]
    fn range_sentinel_composite_prefix_excludes_next_leading_value() {
        use crate::storage::page_format::ColumnType as SchemaColumnType;
        let int_col = [SchemaColumnType::Int];
        let above_zero =
            Value::secondary_range_bounds(&int_col, &[lower_int(0, false)]).expect("> 0");
        assert!(!key_satisfies(&derive_ints(&[0], 1).unwrap(), &above_zero));
        assert!(!key_satisfies(
            &derive_ints(&[i64::MIN], 1).unwrap(),
            &above_zero
        ));
        assert!(!key_satisfies(&derive_ints(&[-1], 1).unwrap(), &above_zero));
        assert!(key_satisfies(&derive_ints(&[1], 1).unwrap(), &above_zero));

        let below_zero =
            Value::secondary_range_bounds(&int_col, &[upper_int(0, false)]).expect("< 0");
        assert!(key_satisfies(&derive_ints(&[-1], 1).unwrap(), &below_zero));
        assert!(key_satisfies(
            &derive_ints(&[i64::MIN], 1).unwrap(),
            &below_zero
        ));
        assert!(!key_satisfies(&derive_ints(&[0], 1).unwrap(), &below_zero));
        assert!(!key_satisfies(&derive_ints(&[1], 1).unwrap(), &below_zero));

        let pair = [SchemaColumnType::Int, SchemaColumnType::Int];
        let at_one = derive_ints(&[1, i64::MAX], 1).unwrap();
        let next_leading = derive_ints(&[2, i64::MIN], 1).unwrap();
        let equal_one = Value::secondary_range_bounds(&pair, &[eq_int(1)]).expect("a = 1");
        let above_one =
            Value::secondary_range_bounds(&pair, &[lower_int(1, false)]).expect("a > 1");
        let prefix_and_tail =
            Value::secondary_range_bounds(&pair, &[eq_int(1), lower_int(2, false)])
                .expect("a = 1 AND b > 2");
        assert!(key_satisfies(&at_one, &equal_one));
        assert!(!key_satisfies(&at_one, &above_one));
        assert!(key_satisfies(&next_leading, &above_one));
        assert!(!key_satisfies(&next_leading, &prefix_and_tail));
        assert!(key_satisfies(&at_one, &prefix_and_tail));

        let both = Value::secondary_range_bounds(
            &int_col,
            &[IndexColumnBound::Range {
                lower: Some(BoundMark {
                    value: Value::Int(0),
                    inclusive: false,
                }),
                upper: Some(BoundMark {
                    value: Value::Int(1),
                    inclusive: true,
                }),
            }],
        )
        .expect("0 < x <= 1");
        assert!(!key_satisfies(&derive_ints(&[0], 1).unwrap(), &both));
        assert!(key_satisfies(&derive_ints(&[1], 1).unwrap(), &both));
        assert!(!key_satisfies(&derive_ints(&[2], 1).unwrap(), &both));
        assert!(!key_satisfies(&derive_ints(&[-1], 1).unwrap(), &both));

        assert!(Value::secondary_range_bounds(&int_col, &[eq_int(1), eq_int(2)],).is_none());
        assert!(Value::secondary_range_bounds(&int_col, &[eq_int_null()]).is_none());
        assert!(Value::secondary_range_bounds(
            &int_col,
            &[IndexColumnBound::Eq(Value::String("1".into()))],
        )
        .is_none());
        assert!(Value::secondary_range_bounds(&pair, &[lower_int(1, false), eq_int(2)],).is_none());
        assert!(Value::secondary_range_bounds(
            &[SchemaColumnType::String(64)],
            &[IndexColumnBound::Eq(Value::String("z".repeat(31)))],
        )
        .is_none());
        assert!(Value::secondary_range_bounds(
            &int_col,
            &[IndexColumnBound::Range {
                lower: None,
                upper: None,
            }],
        )
        .is_none());
    }

    fn eq_int_null() -> IndexColumnBound {
        IndexColumnBound::Eq(Value::Null)
    }

    // ===========================================================================
    // MS66 T1：键派生基座与核验原语
    // ===========================================================================

    #[test]
    fn int_derivation_matches_existing_encodings() {
        use crate::storage::page_format::ColumnType as SchemaColumnType;
        // 单列 INT：与 to_key 既有 8 字节大端逐字节一致。
        for n in [0i64, -1, 1, i64::MIN, i64::MAX] {
            let derived = Value::derive_index_key(
                &[SchemaColumnType::Int],
                &[Value::Int(n)],
            )
            .unwrap_or_else(|| panic!("{n} single int derivation"));
            let legacy = Value::Int(n).to_key().unwrap();
            assert_eq!(derived.as_bytes(), legacy.as_bytes());
        }
        // 多列 INT：与世代 1 既有有序分量编码逐字节一致。
        for (a, b) in [(1i64, i64::MAX), (i64::MIN, i64::MAX), (0, -1)] {
            let derived = Value::derive_index_key(
                &[SchemaColumnType::Int, SchemaColumnType::Int],
                &[Value::Int(a), Value::Int(b)],
            )
            .unwrap_or_else(|| panic!("({a}, {b}) composite int derivation"));
            let legacy = derive_ints(&[a, b], 1).unwrap();
            assert_eq!(derived.as_bytes(), legacy.as_bytes());
        }
        // INT 列收到非 Int 变体：不派生（调用方键位门负责拒绝）。
        assert!(
            Value::derive_index_key(
                &[SchemaColumnType::Int],
                &[Value::String("1".into())],
            )
            .is_none()
        );
    }

    #[test]
    fn canonical_bytes_fixed_vectors_per_type() {
        assert_eq!(
            canonical_key_bytes(&Value::String("ab".into())).unwrap(),
            vec![0x61, 0x62]
        );
        assert_eq!(
            canonical_key_bytes(&Value::Blob(vec![0x00, 0xFF])).unwrap(),
            vec![0x00, 0xFF]
        );
        assert_eq!(
            canonical_key_bytes(&Value::Date(10)).unwrap(),
            vec![0, 0, 0, 10]
        );
        assert_eq!(
            canonical_key_bytes(&Value::Timestamp(1)).unwrap(),
            vec![0, 0, 0, 0, 0, 0, 0, 1]
        );
        assert_eq!(canonical_key_bytes(&Value::Bool(true)).unwrap(), vec![1]);
        assert_eq!(canonical_key_bytes(&Value::Bool(false)).unwrap(), vec![0]);
        // Float：1.5 的 IEEE-754 位模式 0x3FF8000000000000 大端。
        assert_eq!(
            canonical_key_bytes(&Value::Float(1.5)).unwrap(),
            0x3FF8000000000000u64.to_be_bytes().to_vec()
        );
        // Float：-0.0 归一为 +0.0。
        assert_eq!(
            canonical_key_bytes(&Value::Float(-0.0)).unwrap(),
            vec![0u8; 8]
        );
        // DECIMAL：canonical_decimal 后系数 i128 大端 + scale 1 字节；
        // 1.0 与 1.00 同规范字节。
        let one_point_zero = Value::decimal(10, 1);
        let one_point_zero_zero = Value::decimal(100, 2);
        let expected = {
            let mut bytes = 1i128.to_be_bytes().to_vec();
            bytes.push(0);
            bytes
        };
        assert_eq!(canonical_key_bytes(&one_point_zero).unwrap(), expected);
        assert_eq!(
            canonical_key_bytes(&one_point_zero_zero).unwrap(),
            expected
        );
        // Int：i64 大端（组合键内部使用）。
        assert_eq!(
            canonical_key_bytes(&Value::Int(5)).unwrap(),
            vec![0, 0, 0, 0, 0, 0, 0, 5]
        );
        // NULL 不是规范字节的输入（派生入口先裁决 NULL）。
        assert!(canonical_key_bytes(&Value::Null).is_none());
    }

    #[test]
    fn fnv1a128_fixed_vectors() {
        // 空输入 = 偏移基（0x6c62272e07bb0142_62b821756295c58d）。
        assert_eq!(fnv1a128(b""), 0x6c62272e07bb0142_62b821756295c58d);
        assert_eq!(fnv1a128(b"a"), 279349696671665264231447081680185756004);
        assert_eq!(fnv1a128(b"abc"), 221385952392736673300661266466068201275);
        assert_eq!(
            fnv1a128(b"hello"),
            302907886228425533802623465673358913971
        );
    }

    #[test]
    fn hashed_derivation_layout_is_label_reserved_hash() {
        use crate::storage::page_format::ColumnType as SchemaColumnType;
        // 单列 TEXT 'ab'：输入 = tag(2) + u32 长度(2) + b"ab"。
        let key = Value::derive_index_key(
            &[SchemaColumnType::String(255)],
            &[Value::String("ab".into())],
        )
        .expect("hashed derivation");
        let bytes = key.as_bytes();
        assert_eq!(bytes.len(), MAX_KEY_LEN, "hashed key is full width");
        assert_eq!(bytes[0], HASHED_KEY_LABEL, "shape label");
        assert!(
            bytes[1..16].iter().all(|b| *b == 0),
            "reserved bytes are zero"
        );
        assert_eq!(
            &bytes[16..],
            &[0x28, 0xf3, 0xcd, 0xf7, 0xa1, 0x4f, 0xf7, 0x8c, 0x1b, 0xf5, 0x6f, 0xc0, 0x16, 0x53, 0x90, 0x88],
            "hash of tagged component input"
        );
        // 类型标签进哈希输入：同字节不同类型的派生键不同。
        let blob_key = Value::derive_index_key(
            &[SchemaColumnType::Blob],
            &[Value::Blob(b"ab".to_vec())],
        )
        .expect("blob hashed derivation");
        assert_ne!(blob_key.as_bytes(), key.as_bytes());
        // 组合键按列序拼接带标签分量后整体哈希。
        let composite = Value::derive_index_key(
            &[SchemaColumnType::String(8), SchemaColumnType::Int],
            &[Value::String("a".into()), Value::Int(1)],
        )
        .expect("composite hashed derivation");
        assert_ne!(composite.as_bytes(), key.as_bytes());
    }

    #[test]
    fn decimal_scale_spellings_share_derived_key() {
        use crate::storage::page_format::ColumnType as SchemaColumnType;
        let column = SchemaColumnType::Decimal { precision: 10, scale: 2 };
        let a = Value::derive_index_key(&[column.clone()], &[Value::decimal(10, 1)])
            .expect("1.0");
        let b = Value::derive_index_key(&[column], &[Value::decimal(100, 2)])
            .expect("1.00");
        assert_eq!(a.as_bytes(), b.as_bytes(), "1.0 与 1.00 同规范字节同键");
    }

    #[test]
    fn hashed_derivation_is_none_on_null_component() {
        use crate::storage::page_format::ColumnType as SchemaColumnType;
        assert!(
            Value::derive_index_key(
                &[SchemaColumnType::String(8)],
                &[Value::Null],
            )
            .is_none()
        );
        assert!(Value::derive_index_key(
            &[SchemaColumnType::String(8), SchemaColumnType::Int],
            &[Value::Null, Value::Int(1)],
        )
        .is_none());
        assert!(Value::derive_index_key(
            &[SchemaColumnType::String(8), SchemaColumnType::Int],
            &[Value::String("a".into()), Value::Null],
        )
        .is_none());
        // 列数不配对与空列清单不派生。
        assert!(Value::derive_index_key(
            &[SchemaColumnType::Int],
            &[Value::Int(1), Value::Int(2)],
        )
        .is_none());
        assert!(Value::derive_index_key(&[], &[]).is_none());
    }

    #[test]
    fn nan_key_canonical_bytes_are_none() {
        use crate::storage::page_format::ColumnType as SchemaColumnType;
        assert!(canonical_key_bytes(&Value::Float(f64::NAN)).is_none());
        assert!(
            Value::derive_index_key(
                &[SchemaColumnType::Float],
                &[Value::Float(f64::NAN)],
            )
            .is_none(),
            "NaN 键值不派生键（写入路径点名拒绝）"
        );
    }

    #[test]
    fn key_columns_match_distinguishes_collision_values() {
        // 碰撞假设：两个不同值共享同一派生键——核验原语必须按 Value::equals
        // 逐列区分，不依赖键字节。
        assert!(key_columns_match(
            &[Value::String("a".into())],
            &[Value::String("a".into())]
        ));
        assert!(!key_columns_match(
            &[Value::String("a".into())],
            &[Value::String("b".into())]
        ));
        // DECIMAL 规范相等（1.0 == 1.00）判同值。
        assert!(key_columns_match(
            &[Value::decimal(10, 1)],
            &[Value::decimal(100, 2)]
        ));
        // equals 的跨类型臂（Int ↔ Float）保持。
        assert!(key_columns_match(&[Value::Int(1)], &[Value::Float(1.0)]));
        // 不同类型同字节判不等。
        assert!(!key_columns_match(
            &[Value::String("a".into())],
            &[Value::Blob(b"a".to_vec())]
        ));
        // 列数不一致不匹配。
        assert!(!key_columns_match(
            &[Value::Int(1)],
            &[Value::Int(1), Value::Int(2)]
        ));
        assert!(key_columns_match(&[], &[]));
    }

    #[test]
    fn range_sentinel_four_int_columns_use_exact_key_when_full() {
        use crate::storage::page_format::ColumnType as SchemaColumnType;
        let columns = [
            SchemaColumnType::Int,
            SchemaColumnType::Int,
            SchemaColumnType::Int,
            SchemaColumnType::Int,
        ];
        let exact = derive_ints(&[1, 2, 3, 4], 1).expect("four ints");
        assert_eq!(exact.len(), 32);
        let bounds = Value::secondary_range_bounds(
            &columns,
            &[eq_int(1), eq_int(2), eq_int(3), lower_int(4, false)],
        )
        .expect("d > 4");
        let lower = bounds.lower.as_ref().expect("exclusive lower");
        assert!(!lower.inclusive);
        assert_eq!(lower.key.full_data(), exact.full_data());
        assert!(!key_satisfies(&exact, &bounds));
        let next = derive_ints(&[1, 2, 3, 5], 1).expect("next integer");
        assert!(key_satisfies(&next, &bounds));
        let other_prefix = derive_ints(&[1, 2, 4, 5], 1).expect("different third column");
        assert!(!key_satisfies(&other_prefix, &bounds));
        let top = derive_ints(&[1, 2, 3, i64::MAX], 1).expect("last column max");
        assert!(key_satisfies(&top, &bounds));
    }
}
