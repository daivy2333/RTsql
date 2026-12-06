//! PlanBuilder — DML (INSERT/UPDATE/DELETE) + DDL (CREATE/DROP) + JOIN
//! condition extraction.
//!
//! MS07-T03: split from single-file `planner.rs` (T3 migration). All method
//! bodies are moved verbatim; only `impl PlanBuilder` block boundary and
//! per-module imports are introduced.

use super::PlanBuilder;
use crate::executor::datetime::coerce_datetime_write;
use crate::executor::{
    AlterTableNode, AlterTableOp, ColumnConstraint, ColumnDef, ColumnType, CompiledCheck,
    ConflictAction, ConflictArbiter, CreateIndexNode, CreateTableAsSelectNode, CreateTableNode,
    CreateViewNode, DeleteNode, DropIndexNode, DropTableNode, DropViewNode, InsertNode,
    InsertSelectNode, JoinCondition, ParameterExpression, PhysicalPlan, TruncateNode,
    UpdateAssignment, UpdateNode, UpdateValue, UpsertAssignment, UpsertNode, UpsertValueExpr,
    Value, ValueParamSlot,
};
use crate::parser::ast::*;
use crate::parser::error::PlanError;
use crate::parser::value::value_from_sqlparser;
use crate::storage::catalog::{StoredCheck, StoredForeignKey, StoredReferentialAction};
use sqlparser::ast::{
    Assignment, BinaryOperator, ConflictTarget, Expr, OnConflictAction, OnInsert,
};
use std::sync::Arc;

/// MS21 Iter005 (T5-b/D12)：视图定义 SQL 文本长度上限（字节）。catalog 行须
/// 单 slot 可容（页面 4KB 减去行头/既有尾段预留），超限在计划期前置点名
/// 拒绝（不达 `add_slot` 的执行期 PageFull）。具体边界值为非实质实现细节，
/// 契约是「超长 → 计划期拒绝零副作用」。
const MAX_VIEW_SQL_BYTES: usize = 3000;

/// MS63（design D1）：CHECK 约束自动命名——底名可用即采纳，已占用则追加
/// `_2`、`_3` 起递增消歧。`taken` 按分配序累计全部已占用名（自动名 + 用户
/// 名），同语句内后续分配据此判撞。
/// MS65 Iter003（T12）：父表 schema 视图（登记通道或语句内声明的归一形态）。
/// 列类型为存储形态（登记通道 `table_column_types` 同型；语句内经
/// `to_schema_column` 既有转换——CHECK 编译趟同源）。原建表 FK 提取方法内
/// 嵌套定义提升为模块级（ADD COLUMN FK 计划臂复用同一实现——行为零变化）。
pub(crate) struct ParentSchema {
    pub(crate) columns: Vec<(String, crate::storage::page_format::ColumnType)>,
    pub(crate) pk_column: Option<String>,
    pub(crate) unique_sets: Vec<Vec<String>>,
}

/// STRING 长度是存储容量注记（族内互通）；其余变体精确等值（DECIMAL
/// 精度/标度精确比较）。
pub(crate) fn fk_column_types_match(
    child: &crate::storage::page_format::ColumnType,
    parent: &crate::storage::page_format::ColumnType,
) -> bool {
    use crate::storage::page_format::ColumnType as StorageColumnType;
    match (child, parent) {
        (StorageColumnType::String(_), StorageColumnType::String(_)) => true,
        (a, b) => a == b,
    }
}

/// 取 referential action——SET DEFAULT 能力名拒绝（A2），未声明默认
/// NoAction；characteristics 任一字段 Some 能力名拒绝（A4）。
pub(crate) fn fk_resolve_action(
    action: &Option<sqlparser::ast::ReferentialAction>,
    clause: &str,
) -> Result<StoredReferentialAction, PlanError> {
    match action {
        None => Ok(StoredReferentialAction::NoAction),
        Some(sqlparser::ast::ReferentialAction::SetDefault) => Err(
            PlanError::UnsupportedConstraint(match clause {
                "DELETE" => "ON DELETE SET DEFAULT",
                _ => "ON UPDATE SET DEFAULT",
            }),
        ),
        Some(sqlparser::ast::ReferentialAction::Restrict) => {
            Ok(StoredReferentialAction::Restrict)
        }
        Some(sqlparser::ast::ReferentialAction::Cascade) => {
            Ok(StoredReferentialAction::Cascade)
        }
        Some(sqlparser::ast::ReferentialAction::SetNull) => {
            Ok(StoredReferentialAction::SetNull)
        }
        Some(sqlparser::ast::ReferentialAction::NoAction) => {
            Ok(StoredReferentialAction::NoAction)
        }
    }
}

pub(crate) fn fk_reject_characteristics(
    characteristics: &Option<sqlparser::ast::ConstraintCharacteristics>,
) -> Result<(), PlanError> {
    if let Some(chars) = characteristics {
        if chars.deferrable.is_some()
            || chars.initially.is_some()
            || chars.enforced.is_some()
        {
            return Err(PlanError::UnsupportedConstraint(
                "constraint characteristics (DEFERRABLE / INITIALLY / ENFORCED)",
            ));
        }
    }
    Ok(())
}

fn allocate_check_name(base: &str, taken: &mut Vec<String>) -> String {
    if !taken.iter().any(|name| name == base) {
        taken.push(base.to_string());
        return base.to_string();
    }
    let mut suffix = 2u64;
    loop {
        let candidate = format!("{base}_{suffix}");
        if !taken.iter().any(|name| *name == candidate) {
            taken.push(candidate.clone());
            return candidate;
        }
        suffix += 1;
    }
}

fn decimal_column_type(info: sqlparser::ast::ExactNumberInfo) -> Result<ColumnType, PlanError> {
    use sqlparser::ast::ExactNumberInfo;
    let (precision, scale) = match info {
        ExactNumberInfo::None => {
            return Err(PlanError::ParseError(
                "DECIMAL requires precision".to_string(),
            ))
        }
        ExactNumberInfo::Precision(precision) => (precision, 0),
        ExactNumberInfo::PrecisionAndScale(precision, scale) => (precision, scale),
    };
    if !(1..=38).contains(&precision) {
        return Err(PlanError::ParseError(
            "DECIMAL requires precision".to_string(),
        ));
    }
    if scale > precision {
        return Err(PlanError::ParseError(
            "DECIMAL scale must not exceed precision".to_string(),
        ));
    }
    Ok(ColumnType::Decimal {
        precision: precision as u8,
        scale: scale as u8,
    })
}

/// 列类型大写名（声明期 DEFAULT 错误面用，与执行器 column_type_name 同形态）。
fn column_type_name(ct: &ColumnType) -> &'static str {
    match ct {
        ColumnType::Int => "INT",
        ColumnType::String => "STRING",
        ColumnType::Float => "FLOAT",
        ColumnType::Bool => "BOOL",
        ColumnType::Date => "DATE",
        ColumnType::Timestamp => "TIMESTAMP",
        ColumnType::Decimal { .. } => "DECIMAL",
        ColumnType::Blob => "BLOB",
    }
}

/// MS31 Iteration 001（T5）：DML WHERE 定位键位占位符点名拒绝。
///
/// 定位键在计划期物化——`UPDATE`/`DELETE` 的 WHERE 必须是主键等值（值在
/// 计划期可得才能定位行）；参数值到执行期才可得，该位不可达。错误文案
/// 指明该原因，区别于一般性的 PK 文案（谓词形态不对）。
fn reject_parameterized_key_clause(statement: &str, expr: &Expr) -> Result<(), PlanError> {
    if crate::parser::placeholder::expr_has_placeholder(expr) {
        return Err(PlanError::ParseError(format!(
            "parameterized primary key is not supported in {statement} WHERE clause: \
             the locating key is materialized at plan time and is only available at execution time"
        )));
    }
    Ok(())
}

/// 值类型大写名（声明期 DEFAULT 错误面「实际值类型」侧）。
fn value_type_name(v: &Value) -> &'static str {
    match v {
        Value::Int(_) => "INT",
        Value::String(_) => "STRING",
        Value::Float(_) => "FLOAT",
        Value::Bool(_) => "BOOL",
        Value::Date(_) => "DATE",
        Value::Timestamp(_) => "TIMESTAMP",
        Value::Decimal(_) => "DECIMAL",
        Value::Blob(_) => "BLOB",
        Value::Null => "NULL",
    }
}

/// MS29 T4 (D6)：声明期 DEFAULT 字面量与列类型的校验/归一单点——CREATE
/// TABLE 与 ALTER ADD COLUMN 共用，规则与写入值类型一致门对齐。`Ok(None)`
/// = 原样接受；`Ok(Some(v))` = 归一后载荷（FLOAT 列整数字面量无损升格）；
/// `Err` = 计划期点名拒绝（列名/期望/实际），零副作用。
pub(crate) fn validate_default_value(
    col_name: &str,
    col_type: &ColumnType,
    value: &Value,
) -> Result<Option<Value>, PlanError> {
    use crate::storage::page_format::ColumnType as StorageColumnType;
    match (col_type, value) {
        // NULL 豁免——NULL 性由 NOT NULL 门裁决
        (_, Value::Null) => Ok(None),
        // FLOAT 列整数字面量无损升格归一持久化
        (ColumnType::Float, Value::Int(n)) => Ok(Some(Value::Float(*n as f64))),
        // 日期族：String（含 TypedString 归一同态）经写入边界同源强制解析验证
        (ColumnType::Date | ColumnType::Timestamp, _) => {
            let storage_type = match col_type {
                ColumnType::Date => StorageColumnType::Date,
                _ => StorageColumnType::Timestamp,
            };
            match coerce_datetime_write(value, &storage_type) {
                Ok(_) => Ok(None),
                Err(_) => Err(PlanError::DefaultTypeMismatch(format!(
                    "column '{}': DEFAULT {} is not a valid {} value",
                    col_name,
                    value,
                    column_type_name(col_type)
                ))),
            }
        }
        // 同型放行
        (ColumnType::Int, Value::Int(_))
        | (ColumnType::String, Value::String(_))
        | (ColumnType::Float, Value::Float(_))
        | (ColumnType::Bool, Value::Bool(_)) => Ok(None),
        // 其余异型点名拒绝
        (col_type, value) => Err(PlanError::DefaultTypeMismatch(format!(
            "column '{}': expected {}, got {}",
            col_name,
            column_type_name(col_type),
            value_type_name(value)
        ))),
    }
}

/// MS09-T02: structural column-reference probe for the ON classifier (design
/// D5a) — a bare `Identifier` or 2-part `CompoundIdentifier` only.
fn is_structural_column_ref(expr: &Expr) -> bool {
    match expr {
        Expr::Identifier(_) => true,
        Expr::CompoundIdentifier(parts) => parts.len() == 2,
        _ => false,
    }
}

/// MS09-T02 (I015): plan-time ON classification probe (delta spec R4 —
/// structural heuristic, no cost model). AND-recursion mirrors
/// `extract_join_conditions`' shape; a leg qualifies only when it is a bare
/// `Eq` whose both sides are plain column references. Purely structural — no
/// semantic resolution, so the equi forms' existing semantic errors
/// (ColumnNotFound / AmbiguousColumn / …) stay on the Hash path unchanged.
/// The probe-true set is exactly `extract_join_conditions`' acceptance face
/// (`resolve_column_ref` accepts only these two Expr shapes), so the Hash
/// path's input set — and therefore its behavior — is unchanged byte for byte.
pub(crate) fn is_pure_equi_join_on(on_expr: &Expr) -> bool {
    match on_expr {
        Expr::BinaryOp {
            left,
            op: BinaryOperator::And,
            right,
        } => is_pure_equi_join_on(left) && is_pure_equi_join_on(right),
        Expr::BinaryOp {
            left,
            op: BinaryOperator::Eq,
            right,
        } => is_structural_column_ref(left) && is_structural_column_ref(right),
        _ => false,
    }
}

/// MS16 Iteration 000 replan (design D7): shared count-mismatch message for
/// INSERT column-list / row-length rejections (expected vs actual, pointable).
fn insert_count_error(table_name: &str, expected: usize, got: usize) -> PlanError {
    PlanError::ParseError(format!(
        "INSERT INTO '{}' expects {} values, got {}",
        table_name, expected, got
    ))
}

/// MS24 Iteration 001 (D4): shared message for conflict targets that match no
/// arbiterable constraint (composite target, non-unique column, non-INT
/// declared PK, unknown column). SQLite's own wording — the engine has no
/// composite unique constraint, so the message is exact.
fn conflict_target_mismatch() -> PlanError {
    PlanError::ParseError(
        "ON CONFLICT clause does not match any PRIMARY KEY or UNIQUE constraint".to_string(),
    )
}

/// MS24 Iteration 001 (D4): named rejection for `DO UPDATE SET` shapes outside
/// the three supported right-value forms, pointing at the assigned column.
fn upsert_assignment_unsupported(column: &str) -> PlanError {
    PlanError::ParseError(format!(
        "DO UPDATE SET only supports literals, DEFAULT, excluded.<column> and old-row column references; unsupported assignment for column '{}'",
        column
    ))
}

/// MS24 Iteration 000 (D2): VALUES 行值的中间形态——具体值位与 `DEFAULT`
/// 关键字位（sqlparser 0.44 无 `Expr::Default` 变体，VALUES 中的 DEFAULT
/// 关键字落入既有 Identifier 臂）。仅 build_insert 内部存在；
/// `map_insert_values` 填充后输出恒为全宽 `Vec<Vec<Value>>`。
enum InsertValue {
    Val(Value),
    DefaultKeyword,
    /// 参数占位位（MS31 Iteration 001）：`?` 占位的待插值——记录参数序号，
    /// 计划期该位置 `Value::Null` 占位，执行期由 pipeline 物化真实值。
    Param(usize),
}

impl PlanBuilder {
    /// 提取 JOIN ON 条件（支持 AND 组合等值条件）
    ///
    /// T9 replan（design D9）：腿侧别按书写限定符与声明限定符匹配判定——
    /// 归一真实名在自连接两臂恒同，不能作侧身份。两腿异侧按侧装配
    /// （`left_column` 恒为左输入腿，书写反序形态在此归位）；两腿同侧
    /// `InvalidQuery` 点名拒绝零副作用；裸名腿按书写位置定侧，解析仍经
    /// 既有 `resolve_column_ref`（`ColumnRef.table` 真实名不变）。
    ///
    /// I080 一期（T02-C2）：声明限定符自绑定作用域窗口派生——`scope_window`
    /// 末段 = 本步右臂段，其余段 = 左链各臂段（声明序）。段键与声明序的
    /// 唯一事实源 = 作用域表；匹配语义不变（仍经 `qualifier_matches_declared`：
    /// 原文相等或别名归一命中）。
    pub(crate) fn extract_join_conditions(
        &self,
        left_tables: &[String],
        scope_window: &[(String, Vec<String>)],
        right_table: &str,
        on_expr: &Expr,
    ) -> Result<Vec<JoinCondition>, PlanError> {
        // 处理 AND 组合
        if let Expr::BinaryOp {
            left,
            op: BinaryOperator::And,
            right,
        } = on_expr
        {
            let left_conditions =
                self.extract_join_conditions(left_tables, scope_window, right_table, left)?;
            let right_conditions =
                self.extract_join_conditions(left_tables, scope_window, right_table, right)?;
            return Ok(left_conditions
                .into_iter()
                .chain(right_conditions)
                .collect());
        }

        // 处理单一等值条件
        if let Expr::BinaryOp {
            left,
            op: BinaryOperator::Eq,
            right,
        } = on_expr
        {
            // 侧别判定的段键自窗口派生：左链各臂段（声明序）先判，末段
            // （本步右臂段）后判——同既有「左链优先」次序。
            let (right_segment, left_segments) = scope_window
                .split_last()
                .expect("JOIN scope window must contain the right arm segment");
            let left_qualifiers: Vec<String> = left_segments
                .iter()
                .map(|(qualifier, _)| qualifier.clone())
                .collect();
            let right_qualifier = right_segment.0.as_str();
            // 侧别判定（裸名腿 None → 按书写位置：左操作数左输入、右操作数
            // 右输入，与既有按侧解析上下文一致）。
            let first_side = self
                .expr_join_side(left, &left_qualifiers, right_qualifier)?
                .unwrap_or(true);
            let second_side = self
                .expr_join_side(right, &left_qualifiers, right_qualifier)?
                .unwrap_or(false);

            if first_side == second_side {
                return Err(PlanError::InvalidQuery(
                    "JOIN ON condition must reference both sides of the join".into(),
                ));
            }

            let (left_expr, right_expr) = if first_side {
                (left, right)
            } else {
                (right, left)
            };
            let left_ref = self.resolve_column_ref(left_expr, left_tables)?;
            let right_ref = self.resolve_column_ref(right_expr, &[right_table.to_string()])?;

            Ok(vec![JoinCondition {
                left_column: left_ref,
                right_column: right_ref,
            }])
        } else {
            Err(PlanError::UnsupportedExpression(
                "JOIN ON CONSTRAINT".into(),
            ))
        }
    }

    /// T9 replan（design D9）：ON 等值腿的输入侧归属。限定腿按书写限定符与
    /// 声明限定符匹配（左链各臂依次 → 左输入；右臂 → 右输入；均未命中
    /// `TableNotFound` 点名限定符，与 `resolve_qualified_column` 未知限定符
    /// 同面）；裸名腿返回 `None` 交调用方按书写位置定侧。三段/表达式腿在
    /// Hash 接受面外（`is_pure_equi_join_on` 只放行裸名/两段），交
    /// `resolve_column_ref` 既有错误面。
    fn expr_join_side(
        &self,
        expr: &Expr,
        left_qualifiers: &[String],
        right_qualifier: &str,
    ) -> Result<Option<bool>, PlanError> {
        let qualifier = match expr {
            Expr::Identifier(_) => return Ok(None),
            Expr::CompoundIdentifier(parts) if parts.len() == 2 => parts[0].value.to_lowercase(),
            _ => return Ok(None),
        };
        if left_qualifiers
            .iter()
            .any(|declared| self.qualifier_matches_declared(&qualifier, declared))
        {
            return Ok(Some(true));
        }
        if self.qualifier_matches_declared(&qualifier, right_qualifier) {
            return Ok(Some(false));
        }
        Err(PlanError::TableNotFound(qualifier))
    }

    /// Build PhysicalPlan for INSERT statement
    ///
    /// MS24 Iteration 001 (D4): `on` / `replace_into` are consumed explicitly
    /// (the dispatcher no longer drops them with `..`) — an upsert clause is
    /// either planned as `PhysicalPlan::Upsert` or named-rejected, closing the
    /// "clause written but never in effect" silent surface. A statement with
    /// neither keeps the existing `PhysicalPlan::Insert` path byte for byte.
    ///
    /// MS20-T02 Iter001 (D4): a SELECT source takes the `InsertSelect` arm —
    /// the source compiles as a top-level query and its rows are materialized
    /// at execution time (T5). A VALUES source (or a missing source, which
    /// keeps the `MissingField("VALUES")` face) runs the unchanged path below.
    pub(crate) fn build_insert(
        &mut self,
        table_name: &sqlparser::ast::ObjectName,
        columns: &[sqlparser::ast::Ident],
        source: &Option<Box<sqlparser::ast::Query>>,
        on: &Option<OnInsert>,
        replace_into: bool,
    ) -> Result<PhysicalPlan, PlanError> {
        // Extract table name
        let table_name_str = extract_name_from_object(table_name);
        // MS21 Iter005 (T5-c/D12)：视图只读——DML 目标为视图名计划期点名
        // 拒绝（先于 validate_table：视图名不在基表注册表，后者只会给出
        // 误导性的 42P01）。
        self.reject_view_write(&table_name_str)?;
        self.validate_table(&table_name_str)?;
        // MS20-T02: 附加库引用不再在计划期拒绝——DML 目标由 pipeline 的
        // 执行根按路由表选定目标库（design D1）；DDL/CTAS/view 的附加拒绝面
        // 保持（`build_create_table`/`build_alter_table` 等仍调用
        // `reject_attached_write`）。

        // Extract column names
        let columns: Vec<String> = columns.iter().map(|c| c.value.to_lowercase()).collect();

        let select_source = match source.as_deref() {
            // Missing source → existing `MissingField("VALUES")` face below.
            None => None,
            Some(q) => match q.body.as_ref() {
                sqlparser::ast::SetExpr::Values(_) => None,
                _ => Some(q),
            },
        };
        if let Some(source_query) = select_source {
            return self.build_insert_select(
                &table_name_str,
                columns,
                source_query,
                on,
                replace_into,
            );
        }

        // Extract values from source. DECIMAL/BLOB columns keep the literal
        // text; other columns keep the existing number and value parsing.
        let target_types = self.insert_target_types(&table_name_str, &columns);
        let values = self.extract_insert_values(source, &target_types)?;

        // MS16 Iteration 000 replan (BH-2, design D7): apply the column list —
        // validate it as a permutation of the table's columns and reorder each
        // row through the list→table mapping (key-position semantics act on
        // the reordered value).
        let (values, param_slots) = self.map_insert_values(&table_name_str, &columns, values)?;

        // MS63（D6/D7）：目标表 CHECK 约束编译装配（INSERT 与 UPSERT 声明
        // 流程共用单点）。无 CHECK 表装配空清单，节点与执行路径行为不变；
        // 编译失败 = 语句计划期点名拒绝（零副作用）。
        let checks = self.compile_table_checks(&table_name_str.to_lowercase())?;

        match self.build_upsert_action(&table_name_str, on, replace_into)? {
            Some((arbiter, action)) => Ok(PhysicalPlan::Upsert(UpsertNode {
                table_name: table_name_str,
                values,
                param_slots,
                arbiter,
                action,
                checks,
            })),
            None => Ok(PhysicalPlan::Insert(InsertNode {
                table_name: table_name_str,
                columns,
                values,
                param_slots,
                checks,
            })),
        }
    }

    /// MS20-T02 Iter001 (design D4): plan `INSERT INTO <existing> SELECT ...`.
    ///
    /// The source compiles as a **top-level** query (`build_query` — WITH /
    /// DISTINCT / JOIN / views / set operations fully consumed, never the
    /// `building_subquery` suppression). Column-list validation shares the
    /// VALUES semantics: unknown names → `ColumnNotFound`, duplicates named,
    /// and the source width must match the list (or the table width when no
    /// list is given) — an empty source is still structurally validated here
    /// because the width comes from the plan, not from rows. Conflict clauses
    /// reuse `build_upsert_action` (`REPLACE INTO ... SELECT` included).
    fn build_insert_select(
        &mut self,
        table_name: &str,
        columns: Vec<String>,
        source: &sqlparser::ast::Query,
        on: &Option<OnInsert>,
        replace_into: bool,
    ) -> Result<PhysicalPlan, PlanError> {
        let source_plan = self.build_query(source)?;
        let source_width = self.get_plan_output_columns(&source_plan).len();

        let table_name_lower = table_name.to_lowercase();
        let table_columns = self.tables.get(&table_name_lower).ok_or_else(|| {
            PlanError::ParseError(format!("Table '{}' does not exist", table_name))
        })?;
        let defaults = self
            .table_defaults
            .get(&table_name_lower)
            .map(|v| v.as_slice())
            .unwrap_or(&[]);

        // 清单→表列位置映射与 VALUES 通道共享语义（未知 / 重复列同文案）。
        // 未写清单 = 恒等映射（全列按位接收）。
        let target_positions: Vec<usize> = if columns.is_empty() {
            (0..table_columns.len()).collect()
        } else {
            let mut positions = Vec::with_capacity(columns.len());
            for name in &columns {
                let pos = table_columns
                    .iter()
                    .position(|c| c.to_lowercase() == *name)
                    .ok_or_else(|| PlanError::ColumnNotFound(name.clone()))?;
                if positions.contains(&pos) {
                    return Err(PlanError::ParseError(format!(
                        "Duplicate column '{}' in INSERT column list",
                        name
                    )));
                }
                positions.push(pos);
            }
            positions
        };

        // 源宽度必须在计划期对齐接收面（空源同样成立——结构验证不依赖行）。
        let expected = if columns.is_empty() {
            table_columns.len()
        } else {
            columns.len()
        };
        if source_width != expected {
            return Err(insert_count_error(table_name, expected, source_width));
        }

        // 全宽填充：省略位落声明 DEFAULT 或 NULL（与 map_insert_values 的
        // fill 语义一致）；未写清单时恒等映射覆盖全部位置，fill 不被消费。
        let fill = (0..table_columns.len())
            .map(|i| defaults.get(i).cloned().flatten().unwrap_or(Value::Null))
            .collect();

        let upsert = self.build_upsert_action(table_name, on, replace_into)?;
        Ok(PhysicalPlan::InsertSelect(InsertSelectNode {
            table_name: table_name.to_string(),
            columns,
            source: Box::new(source_plan),
            source_width,
            target_positions,
            fill,
            upsert,
        }))
    }

    /// MS24 Iteration 001 (D4): resolve the upsert clause into
    /// `(arbiter, action)`, or `None` when the statement is a plain INSERT.
    fn build_upsert_action(
        &self,
        table_name: &str,
        on: &Option<OnInsert>,
        replace_into: bool,
    ) -> Result<Option<(ConflictArbiter, ConflictAction)>, PlanError> {
        let on = match (on, replace_into) {
            (None, false) => return Ok(None),
            // REPLACE INTO arbitrates every constraint (SQLite: no target
            // concept for the replace form).
            (None, true) => return Ok(Some((ConflictArbiter::All, ConflictAction::Replace))),
            (Some(_), true) => return Err(PlanError::ParseError(
                "REPLACE INTO cannot be combined with an ON CONFLICT or ON DUPLICATE KEY clause"
                    .to_string(),
            )),
            (Some(on), false) => on,
        };

        let conflict = match on {
            OnInsert::DuplicateKeyUpdate(_) => {
                return Err(PlanError::ParseError(
                    "ON DUPLICATE KEY UPDATE is not supported".to_string(),
                ))
            }
            OnInsert::OnConflict(conflict) => conflict,
            // `OnInsert` 非穷尽枚举：未来变体不静默忽略，点名拒绝。
            _ => {
                return Err(PlanError::ParseError(
                    "unsupported INSERT conflict clause".to_string(),
                ))
            }
        };

        let arbiter = match &conflict.conflict_target {
            None => ConflictArbiter::All,
            Some(ConflictTarget::OnConstraint(_)) => {
                return Err(PlanError::ParseError(
                    "ON CONFLICT ON CONSTRAINT is not supported".to_string(),
                ))
            }
            Some(ConflictTarget::Columns(idents)) => {
                if idents.len() != 1 {
                    return Err(conflict_target_mismatch());
                }
                ConflictArbiter::Column(self.resolve_conflict_target(table_name, &idents[0].value)?)
            }
        };

        let action = match &conflict.action {
            OnConflictAction::DoNothing => ConflictAction::DoNothing,
            OnConflictAction::DoUpdate(update) => {
                if update.selection.is_some() {
                    return Err(PlanError::ParseError(
                        "DO UPDATE WHERE is not supported".to_string(),
                    ));
                }
                let mut assignments = Vec::with_capacity(update.assignments.len());
                for assignment in &update.assignments {
                    assignments.push(self.build_upsert_assignment(table_name, assignment)?);
                }
                ConflictAction::DoUpdate(assignments)
            }
        };

        Ok(Some((arbiter, action)))
    }

    /// MS24 Iteration 001 (D4): resolve an explicit single-column conflict
    /// target. Only a PK column or the sole column of a single-column UNIQUE
    /// entry is arbitrable.
    /// MS66（T3）：非 INT 声明主键同样可仲裁——统一派生入口为其建立索引条目，
    /// 执行器仲裁按 `search_all` + 回表值核验裁决冲突（不再依赖 `to_key`
    /// 仅 Int 的前提）。MS66 Iter002（T7/D6）：单列 UNIQUE 不再限 INT——
    /// 非 INT 单列条目同样可仲裁；组合条目的组件列不自动合格。
    fn resolve_conflict_target(&self, table_name: &str, column: &str) -> Result<usize, PlanError> {
        let table_name_lower = table_name.to_lowercase();
        let table_columns = self.tables.get(&table_name_lower).ok_or_else(|| {
            PlanError::ParseError(format!("Table '{}' does not exist", table_name))
        })?;
        let pos = table_columns
            .iter()
            .position(|c| c.to_lowercase() == column.to_lowercase())
            .ok_or_else(conflict_target_mismatch)?;

        let pk = self
            .primary_keys
            .get(&table_name_lower)
            .map(|s| s.as_str())
            .unwrap_or("");
        let is_pk = !pk.is_empty() && pk == column.to_lowercase();
        let is_unique = self
            .table_unique_columns
            .get(&table_name_lower)
            .is_some_and(|entries| entries.iter().any(|cols| cols.as_slice() == [pos]));

        if is_pk || is_unique {
            Ok(pos)
        } else {
            Err(conflict_target_mismatch())
        }
    }

    /// MS24 Iteration 001 (D4): one `DO UPDATE SET` assignment — target column
    /// position plus the three supported right-value forms. A compound left
    /// value (`t.col = ...`) is named-rejected.
    fn build_upsert_assignment(
        &self,
        table_name: &str,
        assignment: &Assignment,
    ) -> Result<UpsertAssignment, PlanError> {
        let name = assignment
            .id
            .last()
            .map(|ident| ident.value.to_lowercase())
            .unwrap_or_default();
        if assignment.id.len() != 1 {
            return Err(upsert_assignment_unsupported(&name));
        }
        let column = self.resolve_column_pos(table_name, &name)?;
        Ok(UpsertAssignment {
            column,
            expr: self.build_upsert_value(table_name, &name, column, &assignment.value)?,
        })
    }

    /// MS24 Iteration 001 (D4): `DO UPDATE SET` right value — literal (with
    /// `DEFAULT` literalized from the declared default), `excluded.col` (the
    /// row being inserted) or a bare column name (the conflicting old row).
    /// Arithmetic / function / nested expressions are named-rejected.
    fn build_upsert_value(
        &self,
        table_name: &str,
        target_name: &str,
        target: usize,
        expr: &Expr,
    ) -> Result<UpsertValueExpr, PlanError> {
        match expr {
            // MS31 Iteration 001（T6）：参数占位位——`DO UPDATE SET` 右值记
            // 参数序号（独立槽位形态），执行期由 pipeline 物化为字面量。
            Expr::Value(sqlparser::ast::Value::Placeholder(text)) => {
                match crate::parser::placeholder::placeholder_index(text) {
                    Some(index) => Ok(UpsertValueExpr::Param(index)),
                    None => Err(PlanError::ParseError(
                        crate::parser::placeholder::unsupported_placeholder_message(text),
                    )),
                }
            }
            Expr::Value(v) => {
                let column_type = self.storage_column_type(table_name, target_name);
                if let Some(parsed) = Self::literal_for_column(expr, column_type.as_ref()) {
                    Ok(UpsertValueExpr::Literal(parsed?))
                } else {
                    Ok(UpsertValueExpr::Literal(value_from_sqlparser(v)?))
                }
            }
            // 类型字面量 plan 期解析（与 `build_update` 同规则）；裸字符串的强制
            // 解析在执行期按目标列类型进行。
            Expr::TypedString { data_type, value } => {
                use sqlparser::ast::{DataType, TimezoneInfo};
                match data_type {
                    DataType::Date => crate::executor::datetime::parse_date(value)
                        .map(Value::Date)
                        .ok_or_else(|| {
                            PlanError::ParseError(format!(
                                "invalid DATE/TIMESTAMP literal: '{value}'"
                            ))
                        })
                        .map(UpsertValueExpr::Literal),
                    DataType::Datetime(_) | DataType::Timestamp(_, TimezoneInfo::None) => {
                        crate::executor::datetime::parse_timestamp(value)
                            .map(Value::Timestamp)
                            .ok_or_else(|| {
                                PlanError::ParseError(format!(
                                    "invalid DATE/TIMESTAMP literal: '{value}'"
                                ))
                            })
                            .map(UpsertValueExpr::Literal)
                    }
                    _ => Err(PlanError::UnsupportedValue),
                }
            }
            Expr::Identifier(ident) => {
                let upper = ident.value.to_uppercase();
                if upper == "NULL" {
                    return Ok(UpsertValueExpr::Literal(Value::Null));
                }
                if upper == "DEFAULT" {
                    let default = self
                        .table_defaults
                        .get(&table_name.to_lowercase())
                        .and_then(|d| d.get(target))
                        .cloned()
                        .flatten()
                        .unwrap_or(Value::Null);
                    return Ok(UpsertValueExpr::Literal(default));
                }
                Ok(UpsertValueExpr::Old(
                    self.resolve_column_pos(table_name, &ident.value)?,
                ))
            }
            Expr::CompoundIdentifier(parts)
                if parts.len() == 2 && parts[0].value.eq_ignore_ascii_case("excluded") =>
            {
                Ok(UpsertValueExpr::Excluded(
                    self.resolve_column_pos(table_name, &parts[1].value)?,
                ))
            }
            _ => Err(upsert_assignment_unsupported(target_name)),
        }
    }

    /// MS24 Iteration 001 (D4): resolve a column name to its position, keeping
    /// the existing `ColumnNotFound` face.
    fn resolve_column_pos(&self, table_name: &str, column: &str) -> Result<usize, PlanError> {
        let table_columns = self.tables.get(&table_name.to_lowercase()).ok_or_else(|| {
            PlanError::ParseError(format!("Table '{}' does not exist", table_name))
        })?;
        table_columns
            .iter()
            .position(|c| c.to_lowercase() == column.to_lowercase())
            .ok_or_else(|| PlanError::ColumnNotFound(column.to_string()))
    }

    /// MS16 Iteration 000 replan (BH-2, design D7): `InsertNode.columns` had no
    /// downstream consumer — values were interpreted positionally in table
    /// column order, so an out-of-order list silently misplaced values, a
    /// partial list panicked in `compute_tuple_size`, and unknown columns were
    /// silently dropped. The list must be a permutation of the table's
    /// columns; rows are reordered through the list→table mapping. A missing
    /// list keeps the existing positional semantics with only a row-length
    /// check (restore/import produce list-less INSERTs and are unaffected).
    ///
    /// MS24 Iteration 000 (D2): the list is relaxed to a SUBSET of the table's
    /// columns (each entry resolves to a distinct known column). Omitted
    /// positions and `DEFAULT`-keyword positions are filled from the table's
    /// declared defaults (`table_defaults`; no default → NULL). Unknown /
    /// duplicate columns and list-less row-length mismatches keep their
    /// existing plan-time rejections; a full list and a list-less INSERT
    /// without DEFAULT keywords behave byte-identically to the previous
    /// semantics. NOT NULL enforcement for filled NULLs stays at the
    /// executor's single gate (no duplicate plan-time path).
    fn map_insert_values(
        &self,
        table_name: &str,
        columns: &[String],
        values: Vec<Vec<InsertValue>>,
    ) -> Result<(Vec<Vec<Value>>, Vec<ValueParamSlot>), PlanError> {
        let table_name_lower = table_name.to_lowercase();
        let table_columns = self.tables.get(&table_name_lower).ok_or_else(|| {
            PlanError::ParseError(format!("Table '{}' does not exist", table_name))
        })?;
        let defaults = self
            .table_defaults
            .get(&table_name_lower)
            .map(|v| v.as_slice())
            .unwrap_or(&[]);

        // 省略位/DEFAULT 关键字位的填充值：声明 DEFAULT → 克隆；无 → NULL。
        let fill =
            |i: usize| -> Value { defaults.get(i).cloned().flatten().unwrap_or(Value::Null) };

        // MS31 Iteration 001（T6）：参数占位位登记——计划期该位置置 NULL
        // 占位，槽位记录（行位 × 列位 → 参数序号），执行期由 pipeline 物化。
        let mut param_slots: Vec<ValueParamSlot> = Vec::new();

        if columns.is_empty() {
            let mut rows_out = Vec::with_capacity(values.len());
            for (row_index, row) in values.into_iter().enumerate() {
                if row.len() != table_columns.len() {
                    return Err(insert_count_error(
                        table_name,
                        table_columns.len(),
                        row.len(),
                    ));
                }
                let mut ordered: Vec<Value> = Vec::with_capacity(table_columns.len());
                for (i, iv) in row.into_iter().enumerate() {
                    match iv {
                        InsertValue::Val(v) => ordered.push(v),
                        InsertValue::DefaultKeyword => ordered.push(fill(i)),
                        InsertValue::Param(param_index) => {
                            param_slots.push(ValueParamSlot {
                                row: row_index,
                                col: i,
                                param_index,
                            });
                            ordered.push(Value::Null);
                        }
                    }
                }
                rows_out.push(ordered);
            }
            return Ok((rows_out, param_slots));
        }

        // The list entries must resolve to distinct known columns (a subset
        // of the table's columns is legal since MS24).
        let mut table_pos: Vec<usize> = Vec::with_capacity(columns.len());
        for name in columns {
            let pos = table_columns
                .iter()
                .position(|c| c.to_lowercase() == *name)
                .ok_or_else(|| PlanError::ColumnNotFound(name.clone()))?;
            if table_pos.contains(&pos) {
                return Err(PlanError::ParseError(format!(
                    "Duplicate column '{}' in INSERT column list",
                    name
                )));
            }
            table_pos.push(pos);
        }

        let mut rows_out = Vec::with_capacity(values.len());
        for (row_index, row) in values.into_iter().enumerate() {
            if row.len() != columns.len() {
                return Err(insert_count_error(table_name, columns.len(), row.len()));
            }
            // 全宽输出：省略位与 DEFAULT 关键字位预填 defaults/NULL，
            // 显式值位经清单→表列映射放置。
            let mut ordered: Vec<Value> = (0..table_columns.len()).map(fill).collect();
            for (requested, target) in table_pos.iter().enumerate() {
                match &row[requested] {
                    InsertValue::Val(v) => ordered[*target] = v.clone(),
                    InsertValue::DefaultKeyword => {}
                    InsertValue::Param(param_index) => {
                        param_slots.push(ValueParamSlot {
                            row: row_index,
                            col: *target,
                            param_index: *param_index,
                        });
                        ordered[*target] = Value::Null;
                    }
                }
            }
            rows_out.push(ordered);
        }
        Ok((rows_out, param_slots))
    }

    /// Extract values from INSERT source (VALUES clause)
    ///
    /// MS24 Iteration 000 (D2): row values are the internal `InsertValue`
    /// shape — `DEFAULT` keywords map to `DefaultKeyword` (sqlparser 0.44
    /// yields `Expr::Identifier("DEFAULT")`), everything else keeps its
    /// existing value resolution wrapped in `Val`. Private: the only caller
    /// is `build_insert` in this module (the `InsertValue` intermediate stays
    /// module-internal).
    pub(crate) fn storage_column_type(
        &self,
        table_name: &str,
        column: &str,
    ) -> Option<crate::storage::page_format::ColumnType> {
        let columns = self.tables.get(&table_name.to_lowercase())?;
        let types = self.table_column_types.get(&table_name.to_lowercase())?;
        let pos = columns
            .iter()
            .position(|name| name.eq_ignore_ascii_case(column))?;
        types.get(pos).cloned()
    }

    fn insert_target_types(
        &self,
        table_name: &str,
        columns: &[String],
    ) -> Vec<crate::storage::page_format::ColumnType> {
        let Some(types) = self.table_column_types.get(&table_name.to_lowercase()) else {
            return Vec::new();
        };
        let Some(table_columns) = self.tables.get(&table_name.to_lowercase()) else {
            return Vec::new();
        };
        if columns.is_empty() {
            return types.clone();
        }
        columns
            .iter()
            .filter_map(|name| {
                let pos = table_columns
                    .iter()
                    .position(|column| column.eq_ignore_ascii_case(name))?;
                types.get(pos).cloned()
            })
            .collect()
    }

    pub(crate) fn literal_for_column(
        expr: &Expr,
        column: Option<&crate::storage::page_format::ColumnType>,
    ) -> Option<Result<Value, PlanError>> {
        use crate::executor::{from_decimal_text, from_hex_text};
        use crate::storage::page_format::ColumnType as SchemaColumnType;
        match column? {
            SchemaColumnType::Decimal { .. } => match expr {
                Expr::Value(sqlparser::ast::Value::Number(text, _)) => Some(
                    from_decimal_text(text)
                        .ok_or_else(|| PlanError::ParseError(format!("Invalid decimal: {text}"))),
                ),
                Expr::UnaryOp {
                    op: sqlparser::ast::UnaryOperator::Minus,
                    expr: inner,
                } => {
                    if let Expr::Value(sqlparser::ast::Value::Number(text, _)) = inner.as_ref() {
                        Some(from_decimal_text(&format!("-{text}")).ok_or_else(|| {
                            PlanError::ParseError(format!("Invalid decimal: -{text}"))
                        }))
                    } else {
                        None
                    }
                }
                _ => None,
            },
            SchemaColumnType::Blob => match expr {
                Expr::Value(sqlparser::ast::Value::HexStringLiteral(text)) => {
                    Some(from_hex_text(text).ok_or_else(|| {
                        PlanError::ParseError(format!("Invalid hex literal: {text}"))
                    }))
                }
                _ => None,
            },
            _ => None,
        }
    }

    fn extract_insert_values(
        &self,
        source: &Option<Box<sqlparser::ast::Query>>,
        target_types: &[crate::storage::page_format::ColumnType],
    ) -> Result<Vec<Vec<InsertValue>>, PlanError> {
        let source = source
            .as_ref()
            .ok_or_else(|| PlanError::MissingField("VALUES".into()))?;

        // Expect SetExpr::Values
        match source.body.as_ref() {
            sqlparser::ast::SetExpr::Values(values) => {
                values
                    .rows
                    .iter()
                    .map(|row| {
                        row.iter()
                            .enumerate()
                            .map(|(index, expr)| {
                                if let Some(parsed) =
                                    Self::literal_for_column(expr, target_types.get(index))
                                {
                                    return parsed.map(InsertValue::Val);
                                }
                                match expr {
                                    // MS31 Iteration 001（T6）：参数占位位——记录
                                    // 参数序号（占位符已按 SQL 文本序编号）。
                                    Expr::Value(sqlparser::ast::Value::Placeholder(text)) => {
                                        match crate::parser::placeholder::placeholder_index(text) {
                                            Some(index) => Ok(InsertValue::Param(index)),
                                            None => Err(PlanError::ParseError(
                                                crate::parser::placeholder::unsupported_placeholder_message(
                                                    text,
                                                ),
                                            )),
                                        }
                                    }
                                    Expr::Value(v) => Ok(InsertValue::Val(value_from_sqlparser(v)?)),
                                    Expr::Identifier(ident) => {
                                        // Handle NULL identifier
                                        if ident.value.to_uppercase() == "NULL" {
                                            Ok(InsertValue::Val(Value::Null))
                                        } else if ident.value.to_uppercase() == "DEFAULT" {
                                            // MS24 Iteration 000 (D2): DEFAULT
                                            // 关键字等价省略（填充在
                                            // map_insert_values 消费 defaults）。
                                            Ok(InsertValue::DefaultKeyword)
                                        } else {
                                            Err(PlanError::UnsupportedValue)
                                        }
                                    }
                                    // MS11-T01 (I040): `-<number>` folds into the
                                    // negative literal; non-numeric operands keep
                                    // the existing rejection (same shape as
                                    // `build_expression`'s UnaryOp::Minus arm).
                                    Expr::UnaryOp {
                                        op: sqlparser::ast::UnaryOperator::Minus,
                                        expr: inner,
                                    } => {
                                        if let Expr::Value(v) = inner.as_ref() {
                                            match value_from_sqlparser(v)? {
                                                Value::Int(n) => {
                                                    Ok(InsertValue::Val(Value::Int(-n)))
                                                }
                                                Value::Float(f) => {
                                                    Ok(InsertValue::Val(Value::Float(-f)))
                                                }
                                                _ => Err(PlanError::UnsupportedValue),
                                            }
                                        } else {
                                            Err(PlanError::UnsupportedValue)
                                        }
                                    }
                                    // MS13 T4: 类型字面量 plan 期解析（决策 2）；
                                    // 解析失败点名报错，非日期族类型名维持既有拒绝。
                                    Expr::TypedString { data_type, value } => {
                                        use sqlparser::ast::{DataType, TimezoneInfo};
                                        match data_type {
                                            DataType::Date => crate::executor::datetime::parse_date(value)
                                                .map(|v| InsertValue::Val(Value::Date(v)))
                                                .ok_or_else(|| {
                                                    PlanError::ParseError(format!(
                                                        "invalid DATE/TIMESTAMP literal: '{value}'"
                                                    ))
                                                }),
                                            DataType::Datetime(_)
                                            | DataType::Timestamp(_, TimezoneInfo::None) => {
                                                crate::executor::datetime::parse_timestamp(value)
                                                    .map(|v| InsertValue::Val(Value::Timestamp(v)))
                                                    .ok_or_else(|| {
                                                        PlanError::ParseError(format!(
                                                            "invalid DATE/TIMESTAMP literal: '{value}'"
                                                        ))
                                                    })
                                            }
                                            _ => Err(PlanError::UnsupportedValue),
                                        }
                                    }
                                    _ => Err(PlanError::UnsupportedValue),
                                }
                            })
                            .collect::<Result<Vec<_>, _>>()
                    })
                    .collect::<Result<Vec<_>, _>>()
            }
            _ => Err(PlanError::UnsupportedStatement("INSERT ... SELECT".into())),
        }
    }

    /// Convert sqlparser DataType to ColumnType. MS13: DATE/TIMESTAMP map
    /// explicitly (decision 1); timezone-aware timestamp, TIME and INTERVAL
    /// are rejected by name — INTERVAL is expression-only and never a stored
    /// column type — while other unknown types keep the String fallback.
    pub(crate) fn convert_data_type(
        &self,
        data_type: &sqlparser::ast::DataType,
    ) -> Result<ColumnType, PlanError> {
        use sqlparser::ast::{DataType, TimezoneInfo};
        match data_type {
            // Integer types -> Int
            DataType::Int(_)
            | DataType::Int4(_)
            | DataType::Integer(_)
            | DataType::BigInt(_)
            | DataType::Int8(_)
            | DataType::SmallInt(_)
            | DataType::Int2(_)
            | DataType::TinyInt(_)
            | DataType::MediumInt(_) => Ok(ColumnType::Int),

            // String types -> String
            DataType::Varchar(_)
            | DataType::Nvarchar(_)
            | DataType::Char(_)
            | DataType::Character(_)
            | DataType::CharacterVarying(_)
            | DataType::CharVarying(_)
            | DataType::Text
            | DataType::Clob(_)
            | DataType::CharacterLargeObject(_)
            | DataType::CharLargeObject(_) => Ok(ColumnType::String),

            // Float types -> Float
            DataType::Float(_)
            | DataType::Float4
            | DataType::Float64
            | DataType::Real
            | DataType::Double
            | DataType::Float8
            | DataType::DoublePrecision => Ok(ColumnType::Float),

            // Boolean types -> Bool
            DataType::Bool | DataType::Boolean => Ok(ColumnType::Bool),

            // MS13: 日期族显式映射（决策 1）——DATETIME 与无时区信息/无时区
            // TIMESTAMP 落 Timestamp；带时区变体与 TIME 点名拒绝。
            DataType::Date => Ok(ColumnType::Date),
            DataType::Datetime(_) => Ok(ColumnType::Timestamp),
            DataType::Timestamp(_, TimezoneInfo::None) => Ok(ColumnType::Timestamp),
            DataType::Timestamp(_, _) => Err(PlanError::ParseError(format!(
                "Unsupported column type: {data_type} (time-zone-aware timestamps are not supported)"
            ))),
            DataType::Time(_, _) => Err(PlanError::ParseError(format!(
                "Unsupported column type: {data_type}"
            ))),

            // MS13: INTERVAL 仅作表达式构造，不可作列类型存储（决策 1）。
            DataType::Interval => Err(PlanError::ParseError(
                "Unsupported column type: INTERVAL (interval is expression-only and cannot be a stored column type)"
                    .to_string(),
            )),

            DataType::Decimal(info) | DataType::Numeric(info) => decimal_column_type(*info),
            DataType::Blob(None)
            | DataType::Bytea
            | DataType::Binary(None)
            | DataType::Varbinary(None) => Ok(ColumnType::Blob),
            DataType::Blob(Some(_))
            | DataType::Binary(Some(_))
            | DataType::Varbinary(Some(_)) => Err(PlanError::ParseError(
                "BLOB does not take a length".to_string(),
            )),

            // MS61 D2（ISS51）: SERIAL 点名拒绝——SERIAL 非关键词，sqlparser
            // 解析为 Custom 类型名；落 String 兜底即「建表成功但声明永不生效」。
            DataType::Custom(type_name, _) => {
                let name = type_name
                    .0
                    .iter()
                    .map(|ident| ident.value.to_lowercase())
                    .collect::<Vec<_>>()
                    .join(".");
                if name == "serial" {
                    Err(PlanError::ParseError(
                        "Unsupported column type: SERIAL".to_string(),
                    ))
                } else {
                    Ok(ColumnType::String)
                }
            }

            // Unknown/unsupported types -> String (existing fallback)
            _ => Ok(ColumnType::String), // Default to String for unknown types
        }
    }

    /// Extract column constraints from sqlparser ColumnDef
    pub(crate) fn extract_column_constraints(
        &self,
        column: &sqlparser::ast::ColumnDef,
    ) -> Result<Vec<ColumnConstraint>, PlanError> {
        let mut constraints = Vec::new();

        for option in &column.options {
            match &option.option {
                sqlparser::ast::ColumnOption::NotNull => {
                    constraints.push(ColumnConstraint::NotNull);
                }
                sqlparser::ast::ColumnOption::Unique {
                    is_primary: false, ..
                } => {
                    constraints.push(ColumnConstraint::Unique);
                }
                sqlparser::ast::ColumnOption::Default(expr) => {
                    let value = self.extract_default_value(expr)?;
                    constraints.push(ColumnConstraint::DefaultValue(value));
                }
                // MS63（design D8）：列级 CHECK 改由 `build_create_table` 的
                // CHECK 提取趟消费（`PrimaryKey` 由 `extract_primary_key`
                // 单独提取的同型先例——约束文本、命名与建表期编译验证需要全
                // 列清单上下文，不在逐列约束提取通道处理）。本通道维持既有
                // NotNull/Unique/DEFAULT/AUTOINCREMENT 面。
                sqlparser::ast::ColumnOption::Check(_) => {}
                // MS65 Iter001（D5）：列级 FOREIGN KEY 改由 `build_create_table`
                // 的 FK 提取趟消费（列级 CHECK 同型先例——命名与建表期矩阵
                // 验证需要全列清单与父表 schema 上下文，不在逐列约束提取通道
                // 处理）。本通道维持既有 NotNull/Unique/DEFAULT/AUTOINCREMENT
                // 面。
                sqlparser::ast::ColumnOption::ForeignKey { .. } => {}
                sqlparser::ast::ColumnOption::DialectSpecific(tokens) => {
                    // MS61 Iteration 001（R7/S11）：AUTOINCREMENT（SQLite 拼写）
                    // 从方言拒绝通道分离——声明必须恰好是 AUTOINCREMENT 单关键
                    // 字 token；其余方言 token（含 MySQL 拼写 AUTO_INCREMENT）
                    // 维持既有点名拒绝（`test_create_table_dialect_specific_
                    // rejected` 见证用例同面，S14 校验在 build_create_table）。
                    let is_autoincrement = tokens.len() == 1
                        && matches!(
                            &tokens[0],
                            sqlparser::tokenizer::Token::Word(word)
                                if word.keyword == sqlparser::keywords::Keyword::AUTOINCREMENT
                        );
                    if is_autoincrement {
                        constraints.push(ColumnConstraint::AutoIncrement);
                    } else {
                        return Err(PlanError::UnsupportedConstraint(
                            "dialect-specific column options",
                        ));
                    }
                }
                // MS61 D2（ISS51）/Iteration 005 D10（ISS55）: GENERATED 声明
                // 点名拒绝——执行器既不消费自增语义也不消费计算列语义，静默
                // 忽略即「建表成功但声明永不生效」。判别字段 generation_expr：
                // sqlparser 0.44 下 Always 同时承载 IDENTITY（无表达式）与
                // VIRTUAL/裸 (expr) 计算列（有表达式），单看 generated_as 会
                // 把计算列误标为 IDENTITY 文案。
                sqlparser::ast::ColumnOption::Generated {
                    generated_as,
                    generation_expr,
                    ..
                } => {
                    // 计算列族（GENERATED+STORED/VIRTUAL/裸、AS 简写三态均
                    // 携带表达式）统一点名拒绝；表达式内容不求值不校验。
                    if generation_expr.is_some() {
                        return Err(PlanError::UnsupportedConstraint(
                            "GENERATED AS (expr) computed column",
                        ));
                    }
                    match generated_as {
                        sqlparser::ast::GeneratedAs::Always => {
                            return Err(PlanError::UnsupportedConstraint(
                                "GENERATED ALWAYS AS IDENTITY",
                            ));
                        }
                        sqlparser::ast::GeneratedAs::ByDefault => {
                            return Err(PlanError::UnsupportedConstraint(
                                "GENERATED BY DEFAULT AS IDENTITY",
                            ));
                        }
                        // ExpStored 形态必带表达式（上方已被计算列臂拒绝），
                        // 无表达式时不可达；防御性同名拒绝，绝不静默接受。
                        sqlparser::ast::GeneratedAs::ExpStored => {
                            return Err(PlanError::UnsupportedConstraint(
                                "GENERATED AS (expr) computed column",
                            ));
                        }
                    }
                }
                // PrimaryKey (is_primary: true) is handled separately by extract_primary_key
                // Null, Comment 等无语义期望选项维持忽略
                _ => {}
            }
        }

        Ok(constraints)
    }

    /// Extract default value from expression
    pub(crate) fn extract_default_value(&self, expr: &Expr) -> Result<Value, PlanError> {
        match expr {
            Expr::Value(v) => value_from_sqlparser(v),
            Expr::Identifier(ident) => {
                if ident.value.to_uppercase() == "NULL" {
                    Ok(Value::Null)
                } else {
                    Err(PlanError::UnsupportedValue)
                }
            }
            // Handle negative numbers: -42
            Expr::UnaryOp {
                op: sqlparser::ast::UnaryOperator::Minus,
                expr,
            } => {
                if let Expr::Value(v) = expr.as_ref() {
                    let value = value_from_sqlparser(v)?;
                    match value {
                        Value::Int(n) => Ok(Value::Int(-n)),
                        Value::Float(f) => Ok(Value::Float(-f)),
                        _ => Err(PlanError::UnsupportedValue),
                    }
                } else {
                    Err(PlanError::UnsupportedValue)
                }
            }
            // MS29 T5: 类型字面量（TypedString，如 `DATE '2026-01-02'`）——
            // 日期族经写入边界同源强制解析验证后以 String 目录形态返回（与
            // 手写 String 声明同态，dump→restore 往返修复）；其余类型维持
            // 既有 UnsupportedValue。
            Expr::TypedString { data_type, value } => {
                use crate::storage::page_format::ColumnType as StorageColumnType;
                use sqlparser::ast::{DataType, TimezoneInfo};
                let storage_type = match data_type {
                    DataType::Date => StorageColumnType::Date,
                    DataType::Timestamp(_, TimezoneInfo::None) => StorageColumnType::Timestamp,
                    _ => return Err(PlanError::UnsupportedValue),
                };
                match coerce_datetime_write(&Value::String(value.clone()), &storage_type) {
                    Ok(_) => Ok(Value::String(value.clone())),
                    Err(_) => Err(PlanError::DefaultTypeMismatch(format!(
                        "invalid {data_type} literal '{value}'"
                    ))),
                }
            }
            _ => Err(PlanError::UnsupportedValue),
        }
    }

    /// Extract primary key from column constraints and table constraints
    pub(crate) fn extract_primary_key(
        &self,
        columns: &[sqlparser::ast::ColumnDef],
        constraints: &[sqlparser::ast::TableConstraint],
    ) -> Result<Option<String>, PlanError> {
        let mut pk_candidates = Vec::new();

        // Check column-level PRIMARY KEY constraints
        for column in columns {
            for option in &column.options {
                if let sqlparser::ast::ColumnOption::Unique {
                    is_primary: true, ..
                } = &option.option
                {
                    pk_candidates.push(column.name.value.to_lowercase());
                }
            }
        }

        // Check table-level PRIMARY KEY constraints (Unique { is_primary: true })
        for constraint in constraints {
            if let sqlparser::ast::TableConstraint::Unique {
                is_primary: true,
                columns: pk_columns,
                ..
            } = constraint
            {
                for pk_col in pk_columns {
                    pk_candidates.push(pk_col.value.to_lowercase());
                }
            }
        }

        // Validate: only single-column PK supported
        match pk_candidates.len() {
            0 => Ok(None),
            1 => Ok(Some(pk_candidates[0].clone())),
            _ => Err(PlanError::MultiplePrimaryKey),
        }
    }

    /// Build PhysicalPlan for CREATE TABLE statement
    ///
    /// MS20 T4：`query` 成分消费为 `CreateTableAsSelect` 计划；`LIKE` / `CLONE`
    /// 与「列清单 + query」混合形态计划期点名拒绝（不再静默建空表或静默忽略
    /// 成分）。
    pub(crate) fn build_create_table(
        &mut self,
        name: &sqlparser::ast::ObjectName,
        columns: &[sqlparser::ast::ColumnDef],
        constraints: &[sqlparser::ast::TableConstraint],
        query: Option<&sqlparser::ast::Query>,
        like: Option<&sqlparser::ast::ObjectName>,
        clone: Option<&sqlparser::ast::ObjectName>,
        temporary: bool,
    ) -> Result<PhysicalPlan, PlanError> {
        // Extract table name
        let table_name = object_name_to_table_name(name);
        // MS20 T3: 附加库一期只读（`CREATE TABLE o.newt` 同样拒绝，CTAS 目标
        // 沿用同一条写库面检查）。
        self.reject_attached_write(&table_name)?;

        // MS21 Iter005 (T5-c/D12)：名称唯一性跨基表与视图——对既有视图名
        // 建表计划期点名拒绝（执行期的基表重名检查不覆盖 kind=View 行）。
        if self.views.contains_key(&table_name) {
            return Err(PlanError::InvalidQuery(format!(
                "view '{table_name}' already exists"
            )));
        }

        // MS61 D3（ISS52）: 临时表点名拒绝——执行器无临时表语义，静默建普通
        // 表即 TEMP 声明被丢弃且数据持久化。`TEMPORARY VIEW` 既有拒绝先例同型。
        if temporary {
            return Err(PlanError::UnsupportedStatement("TEMPORARY TABLE".into()));
        }

        // MS20 T4: 表形态诚实面。`LIKE other` / `CLONE other` 在解析层可表达，
        // 但引擎无对应能力——点名拒绝而不是静默建空表。
        if like.is_some() {
            return Err(PlanError::UnsupportedStatement(
                "CREATE TABLE ... LIKE".into(),
            ));
        }
        if clone.is_some() {
            return Err(PlanError::UnsupportedStatement(
                "CREATE TABLE ... CLONE".into(),
            ));
        }

        if let Some(query) = query {
            // 混合形态：列清单与 query 并存，语义（以谁为准）未定 —— 点名拒绝。
            if !columns.is_empty() {
                return Err(PlanError::UnsupportedStatement(
                    "CREATE TABLE ... AS WITH COLUMN DEFINITIONS".into(),
                ));
            }
            if !constraints.is_empty() {
                return Err(PlanError::UnsupportedStatement(
                    "CREATE TABLE ... AS WITH TABLE CONSTRAINTS".into(),
                ));
            }
            return self.build_create_table_as_select(table_name, query);
        }

        // Check for empty columns
        if columns.is_empty() {
            return Err(PlanError::EmptyColumnDefinition);
        }

        // Extract column definitions
        let mut column_defs: Vec<ColumnDef> = columns
            .iter()
            .map(|col| {
                let col_name = col.name.value.to_lowercase();
                let col_type = self.convert_data_type(&col.data_type)?;
                let col_constraints = self.extract_column_constraints(col)?;
                Ok(ColumnDef {
                    name: col_name,
                    data_type: col_type,
                    constraints: col_constraints,
                })
            })
            .collect::<Result<Vec<_>, PlanError>>()?;

        // MS29 T8: 重复列名计划期拒绝（列名已小写归一，同名与大小写变体同面）。
        // 该形态静默建成会使 dump→restore 必触发 MultiplePrimaryKey。
        for (index, col) in column_defs.iter().enumerate() {
            if column_defs[..index].iter().any(|c| c.name == col.name) {
                return Err(PlanError::InvalidQuery(format!(
                    "duplicate column name '{}'",
                    col.name
                )));
            }
        }

        // MS29 T4: 声明期 DEFAULT 类型校验/归一——NULL 豁免、FLOAT 列整数
        // 升格、日期族强制解析，其余跨类型点名拒绝（与写入值类型一致门同规
        // 则，消除「建表成功但应用默认值的 INSERT 必然失败」分裂）。
        for col in column_defs.iter_mut() {
            for constraint in col.constraints.iter_mut() {
                if let ColumnConstraint::DefaultValue(value) = constraint {
                    if let Some(normalized) =
                        validate_default_value(&col.name, &col.data_type, value)?
                    {
                        *value = normalized;
                    }
                }
            }
        }

        // change 2026-10-13 T3 (design D6): serialized-size precheck — a
        // column whose catalog row (including the declared DEFAULT) cannot
        // fit an empty catalog page is rejected here, named and with zero
        // side effects, instead of failing at execution time with
        // "Page full" after a half-built table. The probe serializes the
        // exact row the create path persists (`to_schema_column` is the
        // same conversion the executor uses), so the threshold is derived
        // from the real page format.
        for (idx, col) in column_defs.iter().enumerate() {
            let schema_col = col.to_schema_column();
            let probe = crate::storage::catalog::CatalogColumnRow {
                table_name: table_name.clone(),
                column_index: idx as u32,
                column_name: schema_col.name.clone(),
                column_type: schema_col.data_type,
                not_null: schema_col.not_null,
                unique: schema_col.unique,
                default_value: schema_col.default_value,
            };
            if !crate::storage::catalog::catalog_column_row_fits(&probe) {
                return Err(PlanError::DefaultTypeMismatch(format!(
                    "column '{}': DEFAULT value is too large for the catalog page capacity",
                    col.name
                )));
            }
        }

        // Extract primary key
        let primary_key = self.extract_primary_key(columns, constraints)?;

        // MS66（R1/S15，design D5）：显式主键声明类型为全部可键控类型
        // （Int、String、Date、Timestamp、Bool、Float、Decimal、Blob——
        // `ColumnType` 全部变体）时建表成功，PK 树照常建立；键派生与唯一性
        // 由运行期统一派生入口承载（T1 `derive_index_key`）。2026-10-03 T2
        // 的「必须 INTEGER」计划期门随之删除——非 INTEGER 显式主键在 MS66
        // 起真实生效。隐式首列主键通道（A1）不受影响。
        let pk_declared_type = primary_key.as_deref().and_then(|pk_col| {
            column_defs
                .iter()
                .find(|c| c.name == pk_col)
                .map(|c| c.data_type.clone())
        });

        // MS61 Iteration 001（R7/S14）：AUTOINCREMENT 位置校验——声明
        // AUTOINCREMENT 的列必须就是显式声明的主键列；`id INT AUTOINCREMENT`
        // （未声明 PK）在此拒绝。隐式首列主键表不满足——create 路径的 PK
        // 必须显式声明。MS66（S15）：主键类型门删除后，AUTOINCREMENT 的
        // 「INTEGER only」前提在本门显式承载——主键列声明类型非 INT 时以
        // 既有文案点名拒绝（错误面与次序不变）。
        let auto_increment_column = column_defs.iter().find_map(|col| {
            col.constraints
                .iter()
                .any(|c| matches!(c, ColumnConstraint::AutoIncrement))
                .then(|| col.name.clone())
        });
        if let Some(ai_col) = &auto_increment_column {
            if primary_key.as_deref() != Some(ai_col.as_str())
                || !matches!(pk_declared_type, Some(ColumnType::Int))
            {
                return Err(PlanError::UnsupportedConstraint(
                    "AUTOINCREMENT (INTEGER PRIMARY KEY columns only)",
                ));
            }
        }

        // MS63（design D8 / proposal 裁定 1、3）：CHECK 声明提取趟——列级在前、
        // 表级在后（提取序即持久化与渲染序）。命名按 D1：用户名采纳（小写
        // 归一）；列级自动名 `<table>_<col>_check`、表级未命名自动名
        // `<table>_check`，已占用追加 `_2`、`_3` 消歧；重复约束名（用户名互
        // 重或与既有名相撞）计划期点名拒绝（S15）。提取完成后逐条建表期编译
        // 验证（guidance #4：新表列名清单先注册进 `self.tables`——builder 为
        // 语句级临时对象，无跨语句泄漏；编译失败 = 建表点名拒绝，零副作用：
        // 此前无任何执行器动作）。既有校验门（重复列/DEFAULT/容量预检/PK/
        // AUTOINCREMENT/UNIQUE）全部先于本趟触发，相对次序不变。
        let mut checks: Vec<StoredCheck> = Vec::new();
        let mut taken_names: Vec<String> = Vec::new();
        for col in columns {
            for option in &col.options {
                if let sqlparser::ast::ColumnOption::Check(expr) = &option.option {
                    let col_name = col.name.value.to_lowercase();
                    let base = format!("{table_name}_{col_name}_check");
                    let name = allocate_check_name(&base, &mut taken_names);
                    // A14/D21：深度守卫前置——先于 `Expr::to_string()` 物化
                    // （Display 渲染递归残余窗在此封死）。
                    super::check::check_expr_depth(expr, &table_name, &name)?;
                    checks.push(StoredCheck {
                        name,
                        expr: expr.to_string(),
                    });
                }
            }
        }
        for constraint in constraints {
            if let sqlparser::ast::TableConstraint::Check { name, expr } = constraint {
                let resolved = match name {
                    Some(ident) => {
                        let user = ident.value.to_lowercase();
                        if taken_names.iter().any(|taken| *taken == user) {
                            return Err(PlanError::InvalidConstraint(format!(
                                "duplicate CHECK constraint name '{user}' on table '{table_name}'"
                            )));
                        }
                        taken_names.push(user.clone());
                        user
                    }
                    None => allocate_check_name(&format!("{table_name}_check"), &mut taken_names),
                };
                // A14/D21：深度守卫前置——先于 `Expr::to_string()` 物化
                //（同列级臂，Display 渲染递归残余窗在此封死）。
                super::check::check_expr_depth(expr, &table_name, &resolved)?;
                checks.push(StoredCheck {
                    name: resolved,
                    expr: expr.to_string(),
                });
            }
        }
        if !checks.is_empty() {
            let column_names: Vec<String> = column_defs.iter().map(|c| c.name.clone()).collect();
            // 列类型经 `to_schema_column` 既有转换取得（executor → storage
            // ColumnType 同源，编译面按 storage 类型签名收参）。
            let column_types: Vec<(String, crate::storage::page_format::ColumnType)> = column_defs
                .iter()
                .map(|c| {
                    let schema_col = c.to_schema_column();
                    (c.name.clone(), schema_col.data_type)
                })
                .collect();
            self.tables.insert(table_name.clone(), column_names);
            for check in &checks {
                self.compile_check(&table_name, &column_types[..], &check.name, &check.expr)?;
            }
        }

        // MS23-T02 / MS63 / MS65 Iter001：表级约束分派——CHECK 由上方提取趟
        // 消费（design D8），PRIMARY KEY 继续由 extract_primary_key 消费，
        // 表级 UNIQUE 属 MS23 Iteration 001，FOREIGN KEY 由下方 FK 提取趟
        // 消费（design D5），Index 类维持点名拒绝。
        for constraint in constraints {
            match constraint {
                sqlparser::ast::TableConstraint::Index { .. } => {
                    return Err(PlanError::UnsupportedConstraint("INDEX/KEY"));
                }
                sqlparser::ast::TableConstraint::FulltextOrSpatial { .. } => {
                    return Err(PlanError::UnsupportedConstraint("FULLTEXT/SPATIAL"));
                }
                _ => {}
            }
        }

        // MS23 Iteration 001 (2.4/D6) + MS66 Iteration 002（D5/D6）：UNIQUE
        // 策略面——
        // (a) 列级 UNIQUE：PK 列声明的 UNIQUE 消费为 PK 索引既有唯一性
        //     （承载面不建第二索引），不拒绝；非 PK 列不再限 INT——INT 列
        //     走旧 positional 段，非 INT 列由承载面登记进扩展节。
        // (b) 表级 UNIQUE{is_primary: false}：单列按列级同规则映射为该列
        //     Unique 标志（to_schema_column 折叠后 catalog 持久化与
        //     dump/schema 渲染自动正确）；组合约束不再拒绝——列名清单携带
        //     进 CreateTableNode，由承载面登记进扩展节。
        let mut unique_constraints: Vec<Vec<String>> = Vec::new();
        for constraint in constraints {
            if let sqlparser::ast::TableConstraint::Unique {
                is_primary: false,
                columns: unique_cols,
                ..
            } = constraint
            {
                if unique_cols.len() > 1 {
                    let columns: Vec<String> = unique_cols
                        .iter()
                        .map(|ident| ident.value.to_lowercase())
                        .collect();
                    for col_name in &columns {
                        column_defs
                            .iter()
                            .find(|c| c.name == *col_name)
                            .ok_or_else(|| PlanError::ColumnNotFound(col_name.clone()))?;
                    }
                    unique_constraints.push(columns);
                    continue;
                }
                let target = unique_cols[0].value.to_lowercase();
                let is_pk = primary_key.as_deref() == Some(target.as_str());
                let col_def = column_defs
                    .iter_mut()
                    .find(|c| c.name == target)
                    .ok_or_else(|| PlanError::ColumnNotFound(target.clone()))?;
                if !is_pk && !col_def.constraints.iter().any(|c| matches!(c, ColumnConstraint::Unique)) {
                        col_def.constraints.push(ColumnConstraint::Unique);
                    }
                }
            }

        // MS65 Iter001（D5）：FOREIGN KEY 声明提取趟——列级在前、表级在后（提取
        // 序即持久化与渲染序）。位于 UNIQUE 折叠之后：自引用判定消费语句内
        // PK/UNIQUE 声明的折叠产物（不查 catalog）。命名按 D1 同族：用户名采纳
        // （小写归一）、列级自动名 `<table>_<col>_fkey`、表级未具名
        // `<table>_fkey`，已占用追加 `_2` 消歧；约束名空间与 CHECK 共享
        // （`taken_names` 已含全部 CHECK 名）。声明校验矩阵逐条计划期点名拒绝
        // 零副作用（此前无任何执行器动作）；既有校验门（重复列/DEFAULT/容量
        // 预检/PK/AUTOINCREMENT/UNIQUE/CHECK 编译）全部先于本趟触发，相对次序
        // 不变。
        let local_unique_singles: Vec<String> = column_defs
            .iter()
            .filter(|c| c.constraints.iter().any(|c| matches!(c, ColumnConstraint::Unique)))
            .map(|c| c.name.clone())
            .collect();
        let foreign_keys = self.build_table_foreign_keys(
            &table_name,
            columns,
            &column_defs,
            &primary_key,
            constraints,
            &local_unique_singles,
            &unique_constraints,
            &mut taken_names,
        )?;

        Ok(PhysicalPlan::CreateTable(CreateTableNode {
            table_name,
            columns: column_defs,
            primary_key,
            auto_increment_column,
            checks,
            unique_constraints,
            foreign_keys,
        }))
    }

/// MS65 Iteration 001（design D5）：FOREIGN KEY 声明提取与校验矩阵（列级
/// `ColumnOption::ForeignKey` + 表级 `TableConstraint::ForeignKey`）。矩阵
/// 逐条计划期点名拒绝零副作用：
///   (1) 父表存在（含自引用；附加库前缀点名拒绝）——父 schema 取自 builder
///       注册通道（pipeline 纯 CREATE TABLE 分支的语句级注入），自引用用
///       语句内 PK/UNIQUE 声明判定（不查 catalog）；
///   (2) 被引用列组合 = 父表显式 PK 或登记 UNIQUE（登记面判定——D17 交互：
///       无显式主键父表的首列 UNIQUE 形态在 001 按「无唯一声明」拒绝）；
///       referred 列清单缺省为父表单列显式 PK；
///   (3) 子引用列数与父列数一致、类型逐族一致（STRING 长度是存储容量注记，
///       族内互通；其余变体精确等值）；
///   (4) `ON DELETE/UPDATE SET DEFAULT` → 能力名拒绝（A2）；未声明默认
///       `NoAction`；
///   (5) characteristics 任一字段 Some（DEFERRABLE/INITIALLY/ENFORCED）→
///       能力名拒绝（A4）。
/// FK 列允许 NULL（A3 豁免语义由写口门承载）；FK 声明不建任何索引（D6）。
/// 命名：用户名采纳（小写归一，重名 → `InvalidConstraint` 建表期同文案族，
/// 约束名空间与 CHECK 共享）；列级自动名 `<table>_<col>_fkey`、表级未具名
/// `<table>_fkey`，占用追加 `_2`。
#[allow(clippy::too_many_arguments)]
fn build_table_foreign_keys(
    &self,
    table_name: &str,
    ast_columns: &[sqlparser::ast::ColumnDef],
    column_defs: &[ColumnDef],
    declared_pk: &Option<String>,
    table_constraints: &[sqlparser::ast::TableConstraint],
    local_unique_singles: &[String],
    local_composite_uniques: &[Vec<String>],
    taken_names: &mut Vec<String>,
) -> Result<Vec<StoredForeignKey>, PlanError> {
    // 自引用 schema 视图惰性构建（语句内 PK/UNIQUE 声明，不查 catalog）。
    // MS65 Iter003（T12）：矩阵 helpers（ParentSchema / fk_column_types_match /
    // resolve_action / reject_characteristics）与登记通道 schema 视图提升为
    // 模块级 / 方法（ADD COLUMN FK 计划臂复用同一实现——行为零变化）。
    let mut self_schema: Option<ParentSchema> = None;
    let mut self_schema_view = || ParentSchema {
        columns: column_defs
            .iter()
            .map(|c| {
                let schema_col = c.to_schema_column();
                (c.name.clone(), schema_col.data_type)
            })
            .collect(),
        pk_column: declared_pk.clone(),
        unique_sets: local_unique_singles
            .iter()
            .map(|name| vec![name.clone()])
            .chain(local_composite_uniques.iter().cloned())
            .collect(),
    };

    // 列级 + 表级声明收集为 (名字候选, 子列清单, 父表名, 父列清单, 两个
    // action, characteristics)。列级无名（自动名通道）。
    enum RawDecl {
        ColumnLevel {
            child_column: String,
            foreign_table: sqlparser::ast::ObjectName,
            referred_columns: Vec<sqlparser::ast::Ident>,
            on_delete: Option<sqlparser::ast::ReferentialAction>,
            on_update: Option<sqlparser::ast::ReferentialAction>,
            characteristics: Option<sqlparser::ast::ConstraintCharacteristics>,
        },
        TableLevel {
            name: Option<sqlparser::ast::Ident>,
            columns: Vec<sqlparser::ast::Ident>,
            foreign_table: sqlparser::ast::ObjectName,
            referred_columns: Vec<sqlparser::ast::Ident>,
            on_delete: Option<sqlparser::ast::ReferentialAction>,
            on_update: Option<sqlparser::ast::ReferentialAction>,
            characteristics: Option<sqlparser::ast::ConstraintCharacteristics>,
        },
    }
    let mut declarations = Vec::new();
    for col in ast_columns {
        for option in &col.options {
            if let sqlparser::ast::ColumnOption::ForeignKey {
                foreign_table,
                referred_columns,
                on_delete,
                on_update,
                characteristics,
            } = &option.option
            {
                declarations.push(RawDecl::ColumnLevel {
                    child_column: col.name.value.to_lowercase(),
                    foreign_table: foreign_table.clone(),
                    referred_columns: referred_columns.clone(),
                    on_delete: on_delete.clone(),
                    on_update: on_update.clone(),
                    characteristics: characteristics.clone(),
                });
            }
        }
    }
    for constraint in table_constraints {
        if let sqlparser::ast::TableConstraint::ForeignKey {
            name,
            columns,
            foreign_table,
            referred_columns,
            on_delete,
            on_update,
            characteristics,
        } = constraint
        {
            declarations.push(RawDecl::TableLevel {
                name: name.clone(),
                columns: columns.clone(),
                foreign_table: foreign_table.clone(),
                referred_columns: referred_columns.clone(),
                on_delete: on_delete.clone(),
                on_update: on_update.clone(),
                characteristics: characteristics.clone(),
            });
        }
    }

    let mut foreign_keys = Vec::with_capacity(declarations.len());
    for decl in declarations {
        // 约束名：列级自动名 `<table>_<col>_fkey`；表级用户名（重名
        // `InvalidConstraint` 同文案族——CHECK 与 FK 共享命名空间）或未具名
        // 自动名 `<table>_fkey`。
        let (constraint_name, child_columns, foreign_table, referred_columns, on_delete, on_update, characteristics) = match decl {
            RawDecl::ColumnLevel { child_column, foreign_table, referred_columns, on_delete, on_update, characteristics } => {
                let base = format!("{table_name}_{child_column}_fkey");
                let name = allocate_check_name(&base, taken_names);
                (name, vec![child_column], foreign_table, referred_columns, on_delete, on_update, characteristics)
            }
            RawDecl::TableLevel { name, columns, foreign_table, referred_columns, on_delete, on_update, characteristics } => {
                let resolved = match name {
                    Some(ident) => {
                        let user = ident.value.to_lowercase();
                        if taken_names.iter().any(|taken| *taken == user) {
                            return Err(PlanError::InvalidConstraint(format!(
                                "duplicate constraint name '{user}' on table '{table_name}'"
                            )));
                        }
                        taken_names.push(user.clone());
                        user
                    }
                    None => allocate_check_name(&format!("{table_name}_fkey"), taken_names),
                };
                let child_columns: Vec<String> = columns
                    .iter()
                    .map(|ident| ident.value.to_lowercase())
                    .collect();
                (resolved, child_columns, foreign_table, referred_columns, on_delete, on_update, characteristics)
            }
        };
        fk_reject_characteristics(&characteristics)?;
        let on_delete = fk_resolve_action(&on_delete, "DELETE")?;
        let on_update = fk_resolve_action(&on_update, "UPDATE")?;

        // 矩阵 (1)：附加库前缀父表点名拒绝（单库 Non-goal；对象名分段 ≥2
        // 即附加引用形态——带引号单段名 "o.p" 不误伤）。
        let parent_parts = crate::parser::ast::object_name_parts(&foreign_table);
        if parent_parts.len() >= 2 {
            return Err(PlanError::UnsupportedConstraint(
                "FOREIGN KEY across attached databases",
            ));
        }
        let parent_table = parent_parts.join(".");

        // 子引用列存在性（本表列清单内解析）；类型取存储形态（与父侧
        // 登记通道同型比较——CHECK 编译趟同源转换）。
        let mut child_types: Vec<crate::storage::page_format::ColumnType> =
            Vec::with_capacity(child_columns.len());
        for name in &child_columns {
            let Some(col_def) = column_defs.iter().find(|c| &c.name == name) else {
                return Err(PlanError::ColumnNotFound(name.clone()));
            };
            child_types.push(col_def.to_schema_column().data_type);
        }

        // 矩阵 (1)：父表存在——自引用用语句内声明，其余取登记通道。
        let is_self_reference = parent_table == table_name;
        let registered_temp: ParentSchema;
        let parent: &ParentSchema = if is_self_reference {
            self_schema.get_or_insert_with(&mut self_schema_view)
        } else {
            registered_temp = self
                .fk_registered_parent_schema(&parent_table)
                .ok_or_else(|| {
                    PlanError::InvalidQuery(format!(
                        "foreign key '{constraint_name}' references non-existent table '{parent_table}'"
                    ))
                })?;
            &registered_temp
        };

        // 矩阵 (2)：referred 列清单缺省 = 父表单列显式 PK；显式清单逐列
        // 解析（父表列清单内）。矩阵 (3)：列数一致、类型逐族一致。
        let referred: Vec<String> = if referred_columns.is_empty() {
            match &parent.pk_column {
                Some(pk) => vec![pk.clone()],
                None => {
                    return Err(PlanError::InvalidConstraint(format!(
                        "foreign key '{constraint_name}' omits the referenced column list, but table '{parent_table}' has no PRIMARY KEY declaration"
                    )))
                }
            }
        } else {
            referred_columns
                .iter()
                .map(|ident| ident.value.to_lowercase())
                .collect()
        };
        let mut parent_types: Vec<crate::storage::page_format::ColumnType> =
            Vec::with_capacity(referred.len());
        for name in &referred {
            let Some((_, parent_ty)) = parent.columns.iter().find(|(col, _)| col == name) else {
                return Err(PlanError::InvalidConstraint(format!(
                    "foreign key '{constraint_name}' references unknown column '{name}' of table '{parent_table}'"
                )));
            };
            parent_types.push(parent_ty.clone());
        }
        if child_types.len() != parent_types.len() {
            return Err(PlanError::InvalidConstraint(format!(
                "foreign key '{constraint_name}' column count ({}) does not match referenced column count ({})",
                child_types.len(),
                parent_types.len()
            )));
        }
        for (child_col, (child_ty, parent_ty)) in
            child_columns.iter().zip(child_types.iter().zip(&parent_types))
        {
            if !fk_column_types_match(child_ty, parent_ty) {
                return Err(PlanError::InvalidConstraint(format!(
                    "foreign key '{constraint_name}' column '{child_col}' type does not match referenced column type ({} vs {})",
                    child_ty.sql_name(),
                    parent_ty.sql_name()
                )));
            }
        }

        // 矩阵 (2)：被引用组合 = 父表显式单列 PK 或登记 UNIQUE（登记面判定
        // ——组合 UNIQUE 的声明序集与 referred 序集逐列相等；D17 交互：无
        // 显式主键父表的首列 UNIQUE 形态在 001 按登记面判为「无唯一声明」）。
        let matches_unique_set = |set: &[String]| set == &referred;
        let target_is_pk = parent
            .pk_column
            .as_deref()
            .is_some_and(|pk| referred.len() == 1 && referred[0] == pk);
        let target_is_unique = parent.unique_sets.iter().any(|set| matches_unique_set(set));
        if !target_is_pk && !target_is_unique {
            return Err(PlanError::InvalidConstraint(format!(
                "foreign key '{constraint_name}' references column(s) ({}) of table '{parent_table}' which has no PRIMARY KEY or UNIQUE declaration",
                referred.join(", ")
            )));
        }

        foreign_keys.push(StoredForeignKey {
            name: constraint_name,
            columns: child_columns,
            parent_table,
            parent_columns: referred,
            on_delete,
            on_update,
        });
    }
    Ok(foreign_keys)
}

    /// MS65 Iter003（T12）：登记通道父表 schema 视图（pipeline 语句级注入的
    /// 父表通道；缺失 = 父表不存在，矩阵 (1) 点名拒绝）。建表臂与 ADD COLUMN
    /// FK 计划臂共用（原 `registered_schema` 闭包提升为方法——行为零变化）。
    /// MS65 Iter003（T16/D17 交互）：unique_sets 取登记面——无显式主键父表的
    /// 首列 UNIQUE 形态经 T16 修复后自然可引用。
    fn fk_registered_parent_schema(&self, parent: &str) -> Option<ParentSchema> {
        let names = self.tables.get(parent)?;
        let types = self.table_column_types.get(parent)?;
        let unique_sets: Vec<Vec<String>> = self
            .table_unique_columns
            .get(parent)
            .map(|entries| {
                entries
                    .iter()
                    .map(|positions| {
                        positions
                            .iter()
                            .filter_map(|idx| names.get(*idx).cloned())
                            .collect::<Vec<String>>()
                    })
                    .collect()
            })
            .unwrap_or_default();
        let pk_column = self
            .explicit_primary_keys
            .contains(parent)
            .then(|| self.primary_keys.get(parent))
            .flatten()
            .cloned();
        Some(ParentSchema {
            columns: names
                .iter()
                .zip(types.iter())
                .map(|(name, ty)| (name.clone(), ty.clone()))
                .collect(),
            pk_column,
            unique_sets,
        })
    }

    /// MS20 T4：CTAS 计划构造。
    ///
    /// 物化表列名取 SELECT 输出表头（既有 `get_plan_output_columns` 投影面），
    /// 序同输出形状。输出列为空（`SELECT` 无表头可达形态）点名拒绝——物化
    /// 零列表无首列主键语义。源计划构造在同一次 `PlanBuilder` 内完成，沿用既有
    /// 子查询/CTE 抑制与列提取校验面。
    fn build_create_table_as_select(
        &mut self,
        table_name: String,
        query: &sqlparser::ast::Query,
    ) -> Result<PhysicalPlan, PlanError> {
        let select = self.build_query(query)?;
        let columns = self.get_plan_output_columns(&select);
        if columns.is_empty() {
            return Err(PlanError::EmptyColumnDefinition);
        }
        // 输出列名重复 → 建表前点名拒绝（物化表列名必须唯一，否则 catalog 列行
        // 语义与列引用消歧都失去依据）。
        for (index, name) in columns.iter().enumerate() {
            if columns[..index].contains(name) {
                return Err(PlanError::UnsupportedStatement(format!(
                    "DUPLICATE OUTPUT COLUMN '{name}'"
                )));
            }
        }
        Ok(PhysicalPlan::CreateTableAsSelect(CreateTableAsSelectNode {
            table_name,
            select: Box::new(select),
            columns,
        }))
    }

    /// Build PhysicalPlan for DROP TABLE statement
    /// MS21 Iter003 (T3-b/c/D9/D10/D13)：`ALTER TABLE` 计划臂——单操作白名单
    /// （AddColumn / DropColumn），其余操作形态与多操作点名拒绝（D14 复用既有
    /// 变体）。目标表存在性经 builder 注册表（pipeline `register_table` 通道
    /// 先行——缺失即 42P01）；附加库目标点名拒绝；ADD 的约束声明 / NOT NULL
    /// × 非空 × 无 DEFAULT 计划期校验，列重复名拒绝。
    pub(crate) fn build_alter_table(
        &mut self,
        stmt: &sqlparser::ast::Statement,
    ) -> Result<PhysicalPlan, PlanError> {
        let sqlparser::ast::Statement::AlterTable {
            name,
            if_exists,
            only,
            operations,
            ..
        } = stmt
        else {
            return Err(PlanError::UnsupportedStatement("ALTER TABLE".into()));
        };
        // IF EXISTS / ONLY 修饰诚实化拒绝（假设 10 同型）
        if *if_exists {
            return Err(PlanError::UnsupportedStatement(
                "ALTER TABLE IF EXISTS".into(),
            ));
        }
        if *only {
            return Err(PlanError::UnsupportedStatement("ALTER TABLE ONLY".into()));
        }
        // 多操作点名拒绝（首版单操作）
        if operations.len() != 1 {
            return Err(PlanError::UnsupportedStatement(format!(
                "MULTI-OPERATION ALTER TABLE ({}, first version supports single-operation statements)",
                operations.len()
            )));
        }

        let table_name = object_name_to_table_name(name);
        // MS20 T3: 附加库一期只读。
        self.reject_attached_write(&table_name)?;

        // 表存在性（pipeline 通道下缺失在 register_table 即被点名拒绝，
        // 此处为直呼构造的防御臂）。MS63 Iter002：取拥有版——ADD COLUMN 带
        // CHECK 时编译趟要把新列名追加进注册条目（`self.tables.insert`）。
        let mut column_list = self
            .tables
            .get(&table_name)
            .ok_or_else(|| PlanError::TableNotFound(table_name.clone()))?
            .clone();

        let op = match &operations[0] {
            sqlparser::ast::AlterTableOperation::AddColumn {
                if_not_exists,
                column_def,
                ..
            } => {
                if *if_not_exists {
                    return Err(PlanError::UnsupportedStatement(
                        "ALTER TABLE ADD COLUMN IF NOT EXISTS".into(),
                    ));
                }
                let column_name = column_def.name.value.to_lowercase();
                if column_list.contains(&column_name) {
                    return Err(PlanError::InvalidQuery(format!(
                        "column '{}' already exists in table '{}'",
                        column_name, table_name
                    )));
                }
                // MS63 Iter002（R8）：CHECK 提取容器——`taken_names` 种子取
                // builder 既有约束清单（`self.table_checks`，register_table_schema
                // 注入），命名复用建表臂同一 `allocate_check_name`（不复制
                // helper）；提取只收集不校验，编译验证趟在全部既有校验门之后
                // （建表臂「既有门先于 CHECK 趟、相对次序不变」先例同型）。
                let mut taken_names: Vec<String> = self
                    .table_checks
                    .get(&table_name)
                    .map(|checks| checks.iter().map(|c| c.name.clone()).collect())
                    .unwrap_or_default();
                let mut new_checks: Vec<StoredCheck> = Vec::new();
                // 约束声明矩阵：UNIQUE/CHECK/FK/方言项——MS65 Iter003（T11/R12）：
                // 列级 UNIQUE 与 PRIMARY KEY 放开（标志提取；存量校验与登记迁移
                // 在执行臂 / alter_add_column）；FK 与方言项仍点名拒绝（MS23 复用）；
                // CHECK 改收集（MS63 Iter002，R8）
                let mut new_unique = false;
                let mut new_primary_key = false;
                // MS65 Iter003（T12/R13）：列级 FOREIGN KEY 收集（矩阵应用在
                // 新列存储类型就绪之后——类型族比较与建表臂同源）。
                let mut new_fk_decls: Vec<(
                    sqlparser::ast::ObjectName,
                    Vec<sqlparser::ast::Ident>,
                    Option<sqlparser::ast::ReferentialAction>,
                    Option<sqlparser::ast::ReferentialAction>,
                    Option<sqlparser::ast::ConstraintCharacteristics>,
                )> = Vec::new();
                for option in &column_def.options {
                    match &option.option {
                        sqlparser::ast::ColumnOption::Unique {
                            is_primary: true, ..
                        } => {
                            new_primary_key = true;
                        }
                        sqlparser::ast::ColumnOption::Unique {
                            is_primary: false, ..
                        } => {
                            new_unique = true;
                        }
                        sqlparser::ast::ColumnOption::Check(expr) => {
                            let base = format!("{table_name}_{column_name}_check");
                            let name = allocate_check_name(&base, &mut taken_names);
                            // A14/D21：深度守卫前置——先于 `Expr::to_string()`
                            // 物化（Display 渲染递归残余窗在此封死；建表提取
                            // 臂同款单守卫）。
                            super::check::check_expr_depth(expr, &table_name, &name)?;
                            new_checks.push(StoredCheck {
                                name,
                                expr: expr.to_string(),
                            });
                        }
                        sqlparser::ast::ColumnOption::ForeignKey {
                            foreign_table,
                            referred_columns,
                            on_delete,
                            on_update,
                            characteristics,
                        } => {
                            new_fk_decls.push((
                                foreign_table.clone(),
                                referred_columns.clone(),
                                on_delete.clone(),
                                on_update.clone(),
                                characteristics.clone(),
                            ));
                        }
                        sqlparser::ast::ColumnOption::DialectSpecific(_) => {
                            return Err(PlanError::UnsupportedConstraint(
                                "dialect-specific options in ADD COLUMN",
                            ));
                        }
                        _ => {}
                    }
                }
                let column_type = self.convert_data_type(&column_def.data_type)?;
                // NOT NULL / DEFAULT 提取（多项 NOT NULL/DEFAULT 视首项）
                let mut not_null = false;
                let mut default_value: Option<Value> = None;
                for option in &column_def.options {
                    match &option.option {
                        sqlparser::ast::ColumnOption::NotNull => not_null = true,
                        sqlparser::ast::ColumnOption::Default(expr) if default_value.is_none() => {
                            default_value = Some(self.extract_default_value(expr)?);
                        }
                        _ => {}
                    }
                }
                // MS29 T6: ADD COLUMN 声明 DEFAULT 适用同款校验/归一（与
                // CREATE TABLE 同一单点，D6 规则一致）。
                if let Some(v) = &default_value {
                    if let Some(normalized) = validate_default_value(&column_name, &column_type, v)?
                    {
                        default_value = Some(normalized);
                    }
                }
                // change 2026-10-13 T3 (design D6): same serialized-size
                // precheck as CREATE TABLE — the column row the ALTER appends
                // must fit an empty catalog page. `to_schema_column` is the
                // same conversion the executor uses for the catalog write.
                let mut probe_constraints = Vec::new();
                if not_null {
                    probe_constraints.push(ColumnConstraint::NotNull);
                }
                // MS65 Iter003（T11）：UNIQUE 旗标进列行字节面（PRIMARY KEY 不
                // 经列行旗标——create_table 先例，pk 独立持久化于 catalog
                // pk_column），容量预检按同面探测。
                if new_unique {
                    probe_constraints.push(ColumnConstraint::Unique);
                }
                if let Some(v) = &default_value {
                    probe_constraints.push(ColumnConstraint::DefaultValue(v.clone()));
                }
                let schema_col = ColumnDef {
                    name: column_name.clone(),
                    data_type: column_type.clone(),
                    constraints: probe_constraints,
                }
                .to_schema_column();
                let probe = crate::storage::catalog::CatalogColumnRow {
                    table_name: table_name.clone(),
                    column_index: column_list.len() as u32,
                    column_name: schema_col.name.clone(),
                    // MS63 Iter002：克隆——storage 类型在下方 CHECK 编译趟仍被
                    // 消费（新列清单位），行为不变。
                    column_type: schema_col.data_type.clone(),
                    not_null: schema_col.not_null,
                    unique: schema_col.unique,
                    default_value: schema_col.default_value,
                };
                if !crate::storage::catalog::catalog_column_row_fits(&probe) {
                    return Err(PlanError::DefaultTypeMismatch(format!(
                        "column '{column_name}': DEFAULT value is too large for the catalog page capacity"
                    )));
                }
                // NOT NULL 无 DEFAULT 且表非空 → 计划期点名拒绝（存量行无法
                // 满足）；表非空判定为 plan_stage 注入的通道输入
                if not_null && default_value.is_none() {
                    let has_rows = self
                        .table_has_live_rows
                        .get(&table_name)
                        .copied()
                        .unwrap_or(false);
                    if has_rows {
                        return Err(PlanError::InvalidQuery(format!(
                            "NOT NULL column '{}' without DEFAULT cannot be added to non-empty table '{}' (existing rows cannot satisfy the constraint)",
                            column_name, table_name
                        )));
                    }
                }
                // MS63 Iter002（R7/R12/D8 同型）：CHECK 编译验证趟——按「现有
                // 列 + 新列」宽度逐条编译。列引用经 `self.tables` 注册清单解析
                // ⇒ 先把条目扩展为新宽度（builder 为语句级临时对象，无跨语句
                // 泄漏）；列类型清单 = 既有 storage 类型（`self.table_column_types`
                // 注入通道）+ 新列声明类型。编译失败（语法域四类点名拒绝 /
                // 未知列 42703）= 计划期点名拒绝零副作用。编译产物与文本清单
                // 同源同序，执行器对存量行求值消费。
                let mut compiled_checks: Vec<CompiledCheck> = Vec::new();
                if !new_checks.is_empty() {
                    let mut compile_columns: Vec<(String, crate::storage::page_format::ColumnType)> =
                        column_list
                            .iter()
                            .enumerate()
                            .map(|(i, name)| {
                                (
                                    name.clone(),
                                    self.table_column_types
                                        .get(&table_name)
                                        .and_then(|types| types.get(i).cloned())
                                        .unwrap_or(crate::storage::page_format::ColumnType::String(
                                            255,
                                        )),
                                )
                            })
                            .collect();
                    compile_columns.push((column_name.clone(), schema_col.data_type.clone()));
                    column_list.push(column_name.clone());
                    self.tables.insert(table_name.clone(), column_list);
                    for check in &new_checks {
                        compiled_checks.push(self.compile_check(
                            &table_name,
                            &compile_columns[..],
                            &check.name,
                            &check.expr,
                        )?);
                    }
                }
                // MS65 Iter003（T12/R13/S26）：列级 FOREIGN KEY——D5 矩阵复用
                //（fk_registered_parent_schema 登记通道视图 + 模块级 helpers，
                // 建表臂同一实现）：附加库前缀 / 父表存在（自引用 = 本表——
                // ALTER 目标已在 builder 登记）/ 被引用组合 = 父显式单列 PK
                // 或登记 UNIQUE（缺省 = 父显式单列 PK）/ 列数与类型族一致 /
                // actions 与 characteristics 能力面。命名：列级自动名
                // `<table>_<col>_fkey`（约束名空间与 CHECK 共享——种子追加
                // 既有 FK 名，table_foreign_keys 通道）。全部计划期点名拒绝
                // 零副作用；通过后 StoredForeignKey（列名形态）随计划节点
                // 下发，列序号解析在执行器 TOCTOU 复检点完成（建表臂同型）。
                let mut new_foreign_keys: Vec<StoredForeignKey> = Vec::new();
                if !new_fk_decls.is_empty() {
                    let mut fk_taken_names: Vec<String> = self
                        .table_foreign_keys
                        .get(&table_name)
                        .map(|fks| fks.iter().map(|fk| fk.name.clone()).collect())
                        .unwrap_or_default();
                    fk_taken_names.extend(taken_names.iter().cloned());
                    let child_storage_type = schema_col.data_type.clone();
                    for (foreign_table, referred_columns, on_delete, on_update, characteristics) in
                        new_fk_decls
                    {
                        let base = format!("{table_name}_{column_name}_fkey");
                        let name = allocate_check_name(&base, &mut fk_taken_names);
                        fk_reject_characteristics(&characteristics)?;
                        let on_delete = fk_resolve_action(&on_delete, "DELETE")?;
                        let on_update = fk_resolve_action(&on_update, "UPDATE")?;
                        let parent_parts = crate::parser::ast::object_name_parts(&foreign_table);
                        if parent_parts.len() >= 2 {
                            return Err(PlanError::UnsupportedConstraint(
                                "FOREIGN KEY across attached databases",
                            ));
                        }
                        let parent_table = parent_parts.join(".");
                        let parent = self
                            .fk_registered_parent_schema(&parent_table)
                            .ok_or_else(|| {
                                PlanError::InvalidQuery(format!(
                                    "foreign key '{name}' references non-existent table '{parent_table}'"
                                ))
                            })?;
                        let referred: Vec<String> = if referred_columns.is_empty() {
                            match &parent.pk_column {
                                Some(pk) => vec![pk.clone()],
                                None => {
                                    return Err(PlanError::InvalidConstraint(format!(
                                        "foreign key '{name}' omits the referenced column list, but table '{parent_table}' has no PRIMARY KEY declaration"
                                    )))
                                }
                            }
                        } else {
                            referred_columns
                                .iter()
                                .map(|ident| ident.value.to_lowercase())
                                .collect()
                        };
                        let mut parent_types: Vec<crate::storage::page_format::ColumnType> =
                            Vec::with_capacity(referred.len());
                        for parent_col in &referred {
                            let Some((_, parent_ty)) =
                                parent.columns.iter().find(|(col, _)| col == parent_col)
                            else {
                                return Err(PlanError::InvalidConstraint(format!(
                                    "foreign key '{name}' references unknown column '{parent_col}' of table '{parent_table}'"
                                )));
                            };
                            parent_types.push(parent_ty.clone());
                        }
                        let child_types = vec![child_storage_type.clone()];
                        if child_types.len() != parent_types.len() {
                            return Err(PlanError::InvalidConstraint(format!(
                                "foreign key '{name}' column count ({}) does not match referenced column count ({})",
                                child_types.len(),
                                parent_types.len()
                            )));
                        }
                        for (child_ty, parent_ty) in child_types.iter().zip(parent_types.iter()) {
                            if !fk_column_types_match(child_ty, parent_ty) {
                                return Err(PlanError::InvalidConstraint(format!(
                                    "foreign key '{name}' column '{column_name}' type does not match referenced column type ({} vs {})",
                                    child_ty.sql_name(),
                                    parent_ty.sql_name()
                                )));
                            }
                        }
                        let target_is_pk = parent
                            .pk_column
                            .as_deref()
                            .is_some_and(|pk| referred.len() == 1 && &referred[0] == pk);
                        let target_is_unique =
                            parent.unique_sets.iter().any(|set| set == &referred);
                        if !target_is_pk && !target_is_unique {
                            return Err(PlanError::InvalidConstraint(format!(
                                "foreign key '{name}' references column(s) ({}) of table '{parent_table}' which has no PRIMARY KEY or UNIQUE declaration",
                                referred.join(", ")
                            )));
                        }
                        new_foreign_keys.push(StoredForeignKey {
                            name,
                            columns: vec![column_name.clone()],
                            parent_table,
                            parent_columns: referred,
                            on_delete,
                            on_update,
                        });
                    }
                }
                AlterTableOp::AddColumn {
                    column_name,
                    column_type,
                    not_null,
                    default_value,
                    unique: new_unique,
                    primary_key: new_primary_key,
                    foreign_keys: new_foreign_keys,
                    checks: new_checks,
                    compiled_checks,
                }
            }
            sqlparser::ast::AlterTableOperation::DropColumn {
                column_name,
                if_exists,
                cascade,
                ..
            } => {
                if *if_exists {
                    return Err(PlanError::UnsupportedStatement(
                        "ALTER TABLE DROP COLUMN IF EXISTS".into(),
                    ));
                }
                if *cascade {
                    return Err(PlanError::UnsupportedStatement(
                        "ALTER TABLE DROP COLUMN CASCADE".into(),
                    ));
                }
                let column_name = column_name.value.to_lowercase();
                let col_index = column_list
                    .iter()
                    .position(|c| *c == column_name)
                    .ok_or_else(|| PlanError::ColumnNotFound(column_name.clone()))?;
                // 守卫矩阵：最后一列 / PK / 唯一声明 / 二级索引引用
                if column_list.len() == 1 {
                    return Err(PlanError::InvalidQuery(
                        "cannot drop the last column of a table (tables must keep at least one column)"
                            .into(),
                    ));
                }
                // MS65 Iter001（T7/R8/S17）：FK 键列计划期点名拒绝——被删列
                // 是本表任一 FK 的键列（子列面，`table_foreign_keys` 通道），
                // 或任一消费 FK 的被引用列（父列面，`table_consumed_by` 反查
                // 通道；消费 FK 的 parent_columns 是本表列序号）。拒绝在窄化
                // 启动之前（零副作用，既有窄化通道零改动）；执行臂防御复检
                // 走 `DependentObjectsExist` 2BP01（D13）。
                let fk_constraint_name = self
                    .table_foreign_keys
                    .get(&table_name)
                    .into_iter()
                    .flatten()
                    .find(|fk| {
                        fk.columns.iter().any(|&idx| {
                            column_list.get(idx).map(|n| n.as_str()) == Some(column_name.as_str())
                        })
                    })
                    .map(|fk| fk.name.clone())
                    .or_else(|| {
                        self.table_consumed_by
                            .iter()
                            .find(|(_, fk)| {
                                fk.parent_table == table_name
                                    && fk.parent_columns.iter().any(|&idx| {
                                        column_list.get(idx).map(|n| n.as_str())
                                            == Some(column_name.as_str())
                                    })
                            })
                            .map(|(_, fk)| fk.name.clone())
                    });
                if let Some(name) = fk_constraint_name {
                    return Err(PlanError::InvalidQuery(format!(
                        "cannot drop column '{column_name}' of table '{table_name}': constrained by foreign key '{name}'"
                    )));
                }
                // MS63 Iter003（R10/S12，proposal 裁定 2 CASCADE 语义的连带
                // 删除面）：存活判定——对持久化约束文本逐条按当前列清单编译，
                // 引用集合含被删列位 ⇒ 连带移除；不引用的保留并随节点全链
                // （窄化布局 / 目录约束节 / WAL 意图记录）携带。编译 Err（损坏
                // 文本，SQL 层不可达，D12）降级 parse-only 名字收集按名判定；
                // 连解析都失败 ⇒ 视同引用移除（不可解析文本永不再可编译）。
                // 存活清单保持声明序；无 CHECK 表为空清单，行为不变。
                let stored_checks = self
                    .table_checks
                    .get(&table_name)
                    .cloned()
                    .unwrap_or_default();
                let mut surviving_checks: Vec<StoredCheck> =
                    Vec::with_capacity(stored_checks.len());
                if !stored_checks.is_empty() {
                    let compile_columns: Vec<(String, crate::storage::page_format::ColumnType)> =
                        column_list
                            .iter()
                            .enumerate()
                            .map(|(i, name)| {
                                (
                                    name.clone(),
                                    self.table_column_types
                                        .get(&table_name)
                                        .and_then(|types| types.get(i).cloned())
                                        .unwrap_or(crate::storage::page_format::ColumnType::String(
                                            255,
                                        )),
                                )
                            })
                            .collect();
                    for check in &stored_checks {
                        let references_dropped = match self.compile_check(
                            &table_name,
                            &compile_columns,
                            &check.name,
                            &check.expr,
                        ) {
                            Ok(compiled) => compiled.referenced_columns.contains(&col_index),
                            Err(_) => match super::check::parse_only_check_column_names(
                                &table_name,
                                &check.expr,
                            ) {
                                Some(names) => names.iter().any(|name| *name == column_name),
                                // 不可解析 ⇒ 视同引用（defensive-unreachable，D12）。
                                None => true,
                            },
                        };
                        if !references_dropped {
                            surviving_checks.push(check.clone());
                        }
                    }
                }
                // PK 列：经 builder 注册的 PK 类型通道在 T3-c 消费；此处仅列
                // 存在性校验，守卫臂由 build 层的独立通道判定（见 T3-c）。
                let _ = col_index;
                AlterTableOp::DropColumn {
                    column_name,
                    surviving_checks,
                }
            }
            // MS65 Iter000（T1/R1）：ADD CONSTRAINT … CHECK——具名/未具名表级
            // CHECK 经建表臂同一命名与编译单元加入既有约束清单；taken_names
            // 种子取 builder 通道既有约束清单（`self.table_checks`，
            // register_table_schema 注入）⇒ ALTER 期新约束名与建表期/此前
            // ALTER 期加入的全部约束消歧。编译验证趟按当前列清单（语法域四类
            // 点名拒绝 / 未知列 42703 / 损坏文本 0A000），计划期零副作用；
            // 非 CHECK 形态维持能力名点名拒绝（零副作用）。
            sqlparser::ast::AlterTableOperation::AddConstraint(constraint) => match constraint {
                sqlparser::ast::TableConstraint::Check { name, expr } => {
                    let mut taken_names: Vec<String> = self
                        .table_checks
                        .get(&table_name)
                        .map(|checks| checks.iter().map(|c| c.name.clone()).collect())
                        .unwrap_or_default();
                    let resolved = match name {
                        Some(ident) => {
                            let user = ident.value.to_lowercase();
                            if taken_names.iter().any(|taken| *taken == user) {
                                return Err(PlanError::InvalidConstraint(format!(
                                    "duplicate CHECK constraint name '{user}' on table '{table_name}'"
                                )));
                            }
                            taken_names.push(user.clone());
                            user
                        }
                        None => allocate_check_name(&format!("{table_name}_check"), &mut taken_names),
                    };
                    // A14/D21：深度守卫前置——先于 `Expr::to_string()` 物化
                    //（S31 残余窗主封位点：walker 阈值远低于 Display 渲染
                    // 递归阈值，守卫必须在此对已解析 Expr 判定）。
                    super::check::check_expr_depth(expr, &table_name, &resolved)?;
                    let check = StoredCheck {
                        name: resolved,
                        expr: expr.to_string(),
                    };
                    let compile_columns: Vec<(String, crate::storage::page_format::ColumnType)> =
                        column_list
                            .iter()
                            .enumerate()
                            .map(|(i, col_name)| {
                                (
                                    col_name.clone(),
                                    self.table_column_types
                                        .get(&table_name)
                                        .and_then(|types| types.get(i).cloned())
                                        .unwrap_or(crate::storage::page_format::ColumnType::String(
                                            255,
                                        )),
                                )
                            })
                            .collect();
                    let compiled = self.compile_check(
                        &table_name,
                        &compile_columns,
                        &check.name,
                        &check.expr,
                    )?;
                    AlterTableOp::AddCheck {
                        checks: vec![check],
                        compiled_checks: vec![compiled],
                    }
                }
                sqlparser::ast::TableConstraint::Unique { is_primary, .. } => {
                    return Err(PlanError::UnsupportedConstraint(if *is_primary {
                        "PRIMARY KEY in ADD CONSTRAINT"
                    } else {
                        "UNIQUE in ADD CONSTRAINT"
                    }));
                }
                sqlparser::ast::TableConstraint::ForeignKey { .. } => {
                    return Err(PlanError::UnsupportedConstraint("FOREIGN KEY in ADD CONSTRAINT"));
                }
                sqlparser::ast::TableConstraint::Index { .. } => {
                    return Err(PlanError::UnsupportedConstraint("INDEX/KEY in ADD CONSTRAINT"));
                }
                sqlparser::ast::TableConstraint::FulltextOrSpatial { .. } => {
                    return Err(PlanError::UnsupportedConstraint(
                        "FULLTEXT/SPATIAL in ADD CONSTRAINT",
                    ));
                }
            },
            // MS65 Iter000（T2/R2）：DROP CONSTRAINT——按名精确移除一条 CHECK
            // 约束（不按表达式文本匹配）。修饰面诚实化：IF EXISTS / CASCADE
            // 点名拒绝（A12，ALTER 族既有纪律同面）；名字不在该表约束清单 →
            // 计划期点名拒绝零副作用（builder 通道既有约束清单判定，与
            // DropColumn 的列存在性计划期拒绝同位）。
            sqlparser::ast::AlterTableOperation::DropConstraint {
                if_exists,
                name,
                cascade,
            } => {
                if *if_exists {
                    return Err(PlanError::UnsupportedStatement(
                        "ALTER TABLE DROP CONSTRAINT IF EXISTS".into(),
                    ));
                }
                if *cascade {
                    return Err(PlanError::UnsupportedStatement(
                        "ALTER TABLE DROP CONSTRAINT CASCADE".into(),
                    ));
                }
                let check_name = name.value.to_lowercase();
                let found = self
                    .table_checks
                    .get(&table_name)
                    .is_some_and(|checks| checks.iter().any(|c| c.name == check_name));
                if !found {
                    return Err(PlanError::InvalidConstraint(format!(
                        "CHECK constraint '{check_name}' not found on table '{table_name}'"
                    )));
                }
                AlterTableOp::DropConstraint { name: check_name }
            }
            // MS65 Iter002（T8/R9）：RENAME TO 提取臂——零数据面目录改名。
            // 目标名小写归一（object_name_to_table_name 已拍平 + 小写）；附加
            // 库限定段经 reject_attached_write 点名（ALTER 目标先例 :2119 同型
            // ——限定段命中注册别名时由 pipeline plan_stage 的 ALTER 臂独立
            // 标记，未注册限定段按既有 DDL 先例作为字面名放行）；目标与旧名相
            // 同 = 计划期 no-op 形态（执行臂直接成功，A8）；目标与任何基表或
            // 视图冲突 → 计划期点名拒绝零副作用（名称空间共享 A8，文案与
            // CREATE VIEW 重名面同源；基表面输入 = `existing_table_names`
            // 加性通道，视图面 = `self.views` 快照）。
            sqlparser::ast::AlterTableOperation::RenameTable { table_name: target } => {
                let new_name = object_name_to_table_name(target);
                self.reject_attached_write(&new_name)?;
                if new_name != table_name {
                    if self.existing_table_names.contains(&new_name) {
                        return Err(PlanError::InvalidQuery(format!(
                            "table '{new_name}' already exists"
                        )));
                    }
                    if self.views.contains_key(&new_name) {
                        return Err(PlanError::InvalidQuery(format!(
                            "view '{new_name}' already exists"
                        )));
                    }
                }
                AlterTableOp::RenameTable { new_name }
            }
            other => {
                // MS65 Iter002（T8，Iter000 Review M1 同区修订）：RENAME TO 与
                // ADD/DROP CONSTRAINT 已有提取臂，兜底文案同步现有支持面。
                return Err(PlanError::UnsupportedStatement(format!(
                    "ALTER TABLE {} (first version supports ADD COLUMN / DROP COLUMN / \
                     ADD CONSTRAINT / DROP CONSTRAINT / RENAME TO only)",
                    alter_operation_name(other)
                )));
            }
        };

        Ok(PhysicalPlan::AlterTable(AlterTableNode {
            table_name,
            operation: op,
        }))
    }

    pub(crate) fn build_drop_table(
        &self,
        names: &[sqlparser::ast::ObjectName],
        if_exists: &bool,
    ) -> Result<PhysicalPlan, PlanError> {
        // Extract table name (only single table supported)
        if names.is_empty() {
            return Err(PlanError::MissingField("table name".into()));
        }

        let table_name = object_name_to_table_name(&names[0]);
        // MS20 T3: 附加库一期只读。
        self.reject_attached_write(&table_name)?;

        Ok(PhysicalPlan::DropTable(DropTableNode {
            table_name,
            if_exists: *if_exists,
        }))
    }

    /// MS21 Iter004 (T4-a)：`TRUNCATE TABLE` 计划臂——物理清空保留定义
    /// （design D11）。白名单：单表目标、无 Hive `PARTITION` 清单；修饰面
    /// 与目标边界全部点名拒绝（D14：复用既有变体，不新增 `PlanError`）。
    /// 表存在性经 builder 注册表（plan_stage 的 register_table 通道先行——
    /// 缺失表/系统保留名/附加库引用即被点名拒绝，此处为直呼构造的防御臂）。
    pub(crate) fn build_truncate(
        &self,
        stmt: &sqlparser::ast::Statement,
    ) -> Result<PhysicalPlan, PlanError> {
        let sqlparser::ast::Statement::Truncate {
            table_name,
            partitions,
            ..
        } = stmt
        else {
            return Err(PlanError::UnsupportedStatement("TRUNCATE".into()));
        };
        // Hive 分区清单点名拒绝（本库无分区概念）
        if partitions.is_some() {
            return Err(PlanError::UnsupportedStatement(
                "TRUNCATE PARTITION (partition lists are not supported)".into(),
            ));
        }
        let table_name = object_name_to_table_name(table_name);
        // MS20 T3: 附加库一期只读。
        self.reject_attached_write(&table_name)?;

        // 表存在性（pipeline 通道下缺失在 register_table 即被点名拒绝，
        // 此处为直呼构造的防御臂）
        self.tables
            .get(&table_name)
            .ok_or_else(|| PlanError::TableNotFound(table_name.clone()))?;

        Ok(PhysicalPlan::Truncate(TruncateNode { table_name }))
    }

    /// MS21 Iter005 (T5-b/D12)：`CREATE VIEW` 计划臂——非物化只读视图。
    ///
    /// 持久化三要素在计划期定形：视图名（小写归一、非限定）、定义 SQL 文本
    /// （`Query::to_string()` 规范化序列化——展开期经 `parse_sql` 重解析）、
    /// 列名清单（显式清单覆盖，缺省取定义输出表头）。创建期对定义
    /// `build_query` 验证（CTAS 先例）——引用必须是已存在的基表或已存在
    /// 视图（缺失 42P01 / 42703 自然上抛），「引用尚不存在的视图」在创建期
    /// 即拒 → 循环引用结构性不可能，运行期无需环检测。修饰面 / 限定名 /
    /// 列选项 / 重名 / 超长定义全部计划期点名拒绝（D14：复用既有变体）。
    pub(crate) fn build_create_view(
        &mut self,
        stmt: &sqlparser::ast::Statement,
    ) -> Result<PhysicalPlan, PlanError> {
        let sqlparser::ast::Statement::CreateView {
            or_replace,
            materialized,
            name,
            columns,
            query,
            options,
            cluster_by,
            with_no_schema_binding,
            if_not_exists,
            temporary,
        } = stmt
        else {
            return Err(PlanError::UnsupportedStatement("CREATE VIEW".into()));
        };

        // 修饰面拒绝矩阵（能力点名，MS19 错误面先例；不静默忽略成分）
        if *or_replace {
            return Err(PlanError::UnsupportedStatement(
                "CREATE OR REPLACE VIEW".into(),
            ));
        }
        if *materialized {
            return Err(PlanError::UnsupportedStatement("MATERIALIZED VIEW".into()));
        }
        if *if_not_exists {
            return Err(PlanError::UnsupportedStatement(
                "CREATE VIEW IF NOT EXISTS".into(),
            ));
        }
        if *temporary {
            return Err(PlanError::UnsupportedStatement("TEMPORARY VIEW".into()));
        }
        if !cluster_by.is_empty() {
            return Err(PlanError::UnsupportedStatement(
                "CREATE VIEW CLUSTER BY".into(),
            ));
        }
        if *with_no_schema_binding {
            return Err(PlanError::UnsupportedStatement(
                "CREATE VIEW WITH NO SCHEMA BINDING".into(),
            ));
        }
        if !matches!(options, sqlparser::ast::CreateTableOptions::None) {
            return Err(PlanError::UnsupportedStatement(
                "CREATE VIEW WITH/OPTIONS (storage options)".into(),
            ));
        }

        // 视图名：单段、非限定（无 schema 层级）；系统保留名拒绝（与
        // CREATE TABLE 同面——视图名与表名共享名称空间纪律）
        let parts = object_name_parts(name);
        if parts.len() != 1 {
            return Err(PlanError::UnsupportedStatement(
                "QUALIFIED VIEW NAME (no schema hierarchy)".into(),
            ));
        }
        let view_name = parts[0].to_lowercase();
        if view_name == crate::storage::TABLES_SYSTEM_NAME
            || view_name == crate::storage::COLUMNS_SYSTEM_NAME
        {
            return Err(PlanError::InvalidQuery(format!(
                "'{view_name}' is a reserved system table name"
            )));
        }

        // 重名：跨基表与视图（名称唯一性不变量；点名拒绝零副作用）
        if self.tables.contains_key(&view_name) {
            return Err(PlanError::InvalidQuery(format!(
                "table '{view_name}' already exists"
            )));
        }
        if self.views.contains_key(&view_name) {
            return Err(PlanError::InvalidQuery(format!(
                "view '{view_name}' already exists"
            )));
        }

        // 列名清单形态：仅裸标识符（列级选项点名拒绝）
        for col in columns {
            if col.options.is_some() {
                return Err(PlanError::UnsupportedStatement(
                    "VIEW COLUMN OPTIONS".into(),
                ));
            }
        }

        // 创建期定义验证（CTAS 先例）：引用缺失 42P01 / 列缺失 42703 自然
        // 上抛；对尚不存在视图的引用也在此 42P01（T5-c 展开钩子未命中的
        // 名字走基表 miss 通道）。
        let definition_plan = self.build_query(query)?;
        let output_columns = self.get_plan_output_columns(&definition_plan);
        if output_columns.is_empty() {
            return Err(PlanError::InvalidQuery(
                "view definition outputs no columns".into(),
            ));
        }
        // 输出列名重复 → 建视图前点名拒绝（CTAS 同型——catalog 列行语义与
        // 列引用消歧都失去依据）
        for (index, col) in output_columns.iter().enumerate() {
            if output_columns[..index].contains(col) {
                return Err(PlanError::UnsupportedStatement(format!(
                    "DUPLICATE OUTPUT COLUMN '{col}'"
                )));
            }
        }

        // 列名清单 = 显式清单（长度须匹配定义输出宽度、无重复名）或定义
        // 输出表头
        let final_columns: Vec<String> = if columns.is_empty() {
            output_columns
        } else {
            if columns.len() != output_columns.len() {
                return Err(PlanError::InvalidQuery(format!(
                    "view column list has {} names but the definition outputs {} columns",
                    columns.len(),
                    output_columns.len()
                )));
            }
            let names: Vec<String> = columns
                .iter()
                .map(|c| c.name.value.to_lowercase())
                .collect();
            for (index, col) in names.iter().enumerate() {
                if names[..index].contains(col) {
                    return Err(PlanError::InvalidQuery(format!(
                        "duplicate column name '{col}' in view column list"
                    )));
                }
            }
            names
        };

        // 定义 SQL 文本 = `Query::to_string()` 规范化序列化；超长前置点名
        // 拒绝（catalog 行单 slot 容量上限，不达执行期 PageFull）
        let sql_text = query.to_string();
        if sql_text.len() > MAX_VIEW_SQL_BYTES {
            return Err(PlanError::InvalidQuery(format!(
                "view definition SQL text too long ({} > {} bytes)",
                sql_text.len(),
                MAX_VIEW_SQL_BYTES
            )));
        }

        Ok(PhysicalPlan::CreateView(CreateViewNode {
            view_name,
            sql: sql_text,
            columns: final_columns,
        }))
    }

    /// MS21 Iter005 (T5-d/D12)：`DROP VIEW` 计划臂——单名、非限定、
    /// `IF EXISTS` 点名拒绝（Forbidden）；视图不存在点名拒绝（plan_stage
    /// 视图通道注入的名单判定，直呼构造同面；D14：视图不存在 →
    /// `TableNotFound` 42P01）。基表名不是视图操作目标——按视图不存在点名。
    pub(crate) fn build_drop_view(
        &self,
        names: &[sqlparser::ast::ObjectName],
        if_exists: &bool,
    ) -> Result<PhysicalPlan, PlanError> {
        if *if_exists {
            return Err(PlanError::UnsupportedStatement(
                "DROP VIEW IF EXISTS".into(),
            ));
        }
        if names.len() != 1 {
            return Err(PlanError::UnsupportedStatement(format!(
                "MULTI-OBJECT DROP VIEW ({}, first version supports single-object statements)",
                names.len()
            )));
        }
        let parts = object_name_parts(&names[0]);
        if parts.len() != 1 {
            return Err(PlanError::UnsupportedStatement(
                "QUALIFIED VIEW NAME (no schema hierarchy)".into(),
            ));
        }
        let view_name = parts[0].to_lowercase();
        if !self.views.contains_key(&view_name) {
            return Err(PlanError::TableNotFound(view_name));
        }
        Ok(PhysicalPlan::DropView(DropViewNode { view_name }))
    }

    /// MS21 Iter002 (T2-c)：`CREATE INDEX` 计划臂——白名单（单列、非唯一、
    /// 声明 INT 列、显式索引名）+ 全形态修饰点名拒绝（D14：复用既有变体，
    /// 不新增 `PlanError`）。表存在性经 builder 注册表（plan_stage 的
    /// register_table 通道先行——缺失即 `TableNotFound` 42P01，此处为直呼
    /// 构造的防御臂）；列存在性 / INT 声明 / 库级重名计划期点名拒绝零副作用。
    /// 对 PK 列建索引允许（冗余但行为等价，不做专门检测）。
    pub(crate) fn build_create_index(
        &self,
        stmt: &sqlparser::ast::Statement,
    ) -> Result<PhysicalPlan, PlanError> {
        let sqlparser::ast::Statement::CreateIndex {
            name,
            table_name,
            using,
            columns,
            unique,
            concurrently,
            if_not_exists,
            include,
            nulls_distinct,
            predicate,
        } = stmt
        else {
            return Err(PlanError::UnsupportedStatement("CREATE INDEX".into()));
        };

        // 修饰面拒绝矩阵（能力点名，MS19 错误面先例；不静默忽略成分）
        if *unique {
            return Err(PlanError::UnsupportedStatement(
                "CREATE UNIQUE INDEX".into(),
            ));
        }
        if *concurrently {
            return Err(PlanError::UnsupportedStatement(
                "CREATE INDEX CONCURRENTLY".into(),
            ));
        }
        if *if_not_exists {
            return Err(PlanError::UnsupportedStatement(
                "CREATE INDEX IF NOT EXISTS".into(),
            ));
        }
        if using.is_some() {
            return Err(PlanError::UnsupportedStatement(
                "CREATE INDEX USING (access method)".into(),
            ));
        }
        if !include.is_empty() {
            return Err(PlanError::UnsupportedStatement(
                "CREATE INDEX INCLUDE".into(),
            ));
        }
        if nulls_distinct.is_some() {
            return Err(PlanError::UnsupportedStatement(
                "CREATE INDEX NULLS DISTINCT".into(),
            ));
        }
        if predicate.is_some() {
            return Err(PlanError::UnsupportedStatement(
                "PARTIAL INDEX (WHERE clause)".into(),
            ));
        }

        // 显式索引名（sqlparser 的 `CREATE INDEX ON t(c)` 自动命名形态不
        // 支持——MissingField 点名）；限定名（schema.idx）拒绝（无 schema 层级）
        let Some(name) = name else {
            return Err(PlanError::MissingField("index name".into()));
        };
        let parts = object_name_parts(name);
        if parts.len() != 1 {
            return Err(PlanError::UnsupportedStatement(
                "QUALIFIED INDEX NAME (no schema hierarchy)".into(),
            ));
        }
        let index_name = parts[0].to_lowercase();

        let table_name = object_name_to_table_name(table_name);
        // MS20 T3: 附加库一期只读。
        self.reject_attached_write(&table_name)?;

        // 表存在性（直呼构造的防御臂；pipeline 通道下缺失在 register_table
        // 即被点名拒绝，不达此处）
        if !self.tables.contains_key(&table_name) {
            return Err(PlanError::TableNotFound(table_name));
        }

        if columns.is_empty() {
            return Err(PlanError::MissingField("index column".into()));
        }

        // 裸列名才能建索引。表达式和缺失列先于类型、重复列和宽度检查。
        let column_list = &self.tables[&table_name];
        let mut column_names = Vec::with_capacity(columns.len());
        let mut column_indexes = Vec::with_capacity(columns.len());
        for column in columns {
            let Expr::Identifier(ident) = &column.expr else {
                return Err(PlanError::UnsupportedStatement("EXPRESSION INDEX".into()));
            };
            let column_name = ident.value.to_lowercase();
            let Some(column_index) = column_list
                .iter()
                .position(|c| c.to_lowercase() == column_name)
            else {
                return Err(PlanError::ColumnNotFound(column_name));
            };
            column_names.push(column_name);
            column_indexes.push(column_index);
        }

        // MS66（R6）：类型门放开到全部可键控列类型——ColumnVariant 全集
        // （Int、String、Float、Bool、Date、Timestamp、DECIMAL、BLOB）都有
        // 派生形态，普通二级索引列无键位门（NaN 值派生 None 不入树、不报
        // 错）。缺登记类型仍点名拒绝（直呼构造的防御臂）。
        use crate::storage::page_format::ColumnType as SchemaColumnType;
        let declared = self.table_column_types.get(&table_name);
        for (column_name, column_index) in column_names.iter().zip(column_indexes.iter()) {
            let supported = declared
                .and_then(|types| types.get(*column_index))
                .is_some();
            if !supported {
                return Err(PlanError::UnsupportedStatement(format!(
                    "INDEX ON UNSUPPORTED COLUMN '{}' (column type is not registered)",
                    column_name
                )));
            }
        }

        let mut seen_names = Vec::with_capacity(column_names.len());
        for column_name in &column_names {
            if seen_names.iter().any(|seen: &String| seen == column_name) {
                return Err(PlanError::InvalidQuery(format!(
                    "duplicate column name '{}'",
                    column_name
                )));
            }
            seen_names.push(column_name.clone());
        }

        let all_int = column_indexes.iter().all(|column_index| {
            declared
                .and_then(|types| types.get(*column_index))
                .is_some_and(|column_type| matches!(column_type, SchemaColumnType::Int))
        });
        if all_int && column_indexes.len() > 4 {
            return Err(PlanError::UnsupportedStatement(
                "MULTI-COLUMN INDEX EXCEEDS 32-BYTE KEY".into(),
            ));
        }

        // 库级重名（plan_stage 注入的全库名单；点名拒绝零副作用）
        if self.existing_index_names.contains(&index_name) {
            return Err(PlanError::InvalidQuery(format!(
                "index '{}' already exists",
                index_name
            )));
        }

        // MS66（D5）：世代按键列类型集合赋值——全部键列 Int 走世代 1 有序
        // 编码（键字节与既有编码逐字节一致，>4 列拒绝保持在上面的 all_int
        // 门）；任一非 INT 键列走世代 2 哈希派生（无容量上限）。CREATE INDEX
        // 不再产出世代 0；混型组合不加列数门（哈希形态无容量上限）。
        let generation = if all_int { 1 } else { 2 };

        Ok(PhysicalPlan::CreateIndex(CreateIndexNode {
            index_name,
            table_name,
            column_index: column_indexes[0],
            column_name: column_names[0].clone(),
            generation,
            extra_column_indexes: column_indexes[1..].to_vec(),
        }))
    }

    /// MS21 Iter002 (T2-f)：`DROP INDEX` 计划臂——单名、非限定、`IF EXISTS`
    /// 点名拒绝（假设 10 诚实化）；索引不存在按计划期名单点名拒绝。
    pub(crate) fn build_drop_index(
        &self,
        names: &[sqlparser::ast::ObjectName],
        if_exists: &bool,
    ) -> Result<PhysicalPlan, PlanError> {
        if names.is_empty() {
            return Err(PlanError::MissingField("index name".into()));
        }
        if names.len() > 1 {
            return Err(PlanError::UnsupportedStatement(
                "MULTIPLE INDEX NAMES".into(),
            ));
        }
        let parts = object_name_parts(&names[0]);
        if parts.len() != 1 {
            return Err(PlanError::UnsupportedStatement(
                "QUALIFIED INDEX NAME (no schema hierarchy)".into(),
            ));
        }
        if *if_exists {
            return Err(PlanError::UnsupportedStatement(
                "DROP INDEX IF EXISTS".into(),
            ));
        }
        let index_name = parts[0].to_lowercase();
        if !self.existing_index_names.contains(&index_name) {
            return Err(PlanError::InvalidQuery(format!(
                "index '{}' does not exist",
                index_name
            )));
        }
        Ok(PhysicalPlan::DropIndex(DropIndexNode { index_name }))
    }

    /// Build PhysicalPlan for UPDATE statement
    ///
    /// Only supports single column update with primary key WHERE clause
    pub(crate) fn build_update(
        &self,
        table: &sqlparser::ast::TableWithJoins,
        assignments: &[sqlparser::ast::Assignment],
        selection: &Option<Expr>,
    ) -> Result<PhysicalPlan, PlanError> {
        // Extract table name
        let table_name = extract_table_name(std::slice::from_ref(table))?;
        // MS21 Iter005 (T5-c/D12)：视图只读（先于 validate_table，同 INSERT）。
        self.reject_view_write(&table_name)?;
        self.validate_table(&table_name)?;
        // MS20-T02: 附加库目标不再计划期拒绝（见 `build_insert`）。

        // change 2026-10-04-external-review-gaps T6：无 WHERE → 全表形态
        // （`key: None`，第一重门移除）；带 WHERE 维持既有 PK 等值提取链，
        // 第二重门文案与语义逐字节（一般谓词维持点名拒绝）。
        // MS31 Iteration 001（T5）：DML WHERE 定位键位占位符点名拒绝——定位键
        // 为计划期物化（值在计划期可得才能定位行），参数值到执行期才可得，
        // 该位不可达。区别于一般性的 PK 文案（谓词形态不对）。
        if let Some(where_expr) = selection.as_ref() {
            reject_parameterized_key_clause("UPDATE", where_expr)?;
        }
        // MS66（T15/D4）：定位键 + 探测值提取（`extract_pk_probe_from_where`
        // ——与原定位键提取同门同派生）——执行器据探测值回表核验，碰撞态下
        // 只作用值匹配行。提取不可得（无定位键/不可派生/一般谓词）维持既有
        // 点名拒绝面逐字节。
        let (key, pk_probe) = match selection.as_ref() {
            None => (None, None),
            Some(where_expr) => {
                let Some((key, probe)) =
                    self.extract_pk_probe_from_where(&table_name, where_expr)?
                else {
                    return Err(PlanError::ParseError(
                        "UPDATE requires primary key equality in WHERE clause".into(),
                    ));
                };
                (Some(key), Some(probe))
            }
        };
        // Only support single column update
        // change 2026-10-03-practical-core-gaps T8：单赋值限制解除——逐赋值
        // 右值路由为 Literal（既有语义逐字节）或 Expression（既有值表达式
        // 内核编译，执行器对旧行快照求值）；子查询显式点名拒绝，聚合经内核
        // 既有未注册函数通道点名拒绝。
        let mut parsed_assignments = Vec::with_capacity(assignments.len());
        for assignment in assignments {
            // Extract column name
            if assignment.id.len() != 1 {
                return Err(PlanError::UnsupportedStatement(
                    "COMPOUND ASSIGNMENT TARGET".into(),
                ));
            }
            let column = assignment.id[0].value.to_lowercase();

            // Extract new value
            let value = match &assignment.value {
                // MS31 Iteration 001（T6）：参数占位位改路由表达式臂——执行器
                // 对命中行旧行快照求值，参数走 owned evaluate 真值通道。
                Expr::Value(sqlparser::ast::Value::Placeholder(text)) => {
                    match crate::parser::placeholder::placeholder_param_name(text) {
                        Some(name) => UpdateValue::Expression(Arc::new(ParameterExpression::new(
                            name.to_string(),
                        ))),
                        None => {
                            return Err(PlanError::ParseError(
                                crate::parser::placeholder::unsupported_placeholder_message(text),
                            ))
                        }
                    }
                }
                Expr::Value(v) => {
                    let column_type = self.storage_column_type(&table_name, &column);
                    if let Some(parsed) =
                        Self::literal_for_column(&assignment.value, column_type.as_ref())
                    {
                        UpdateValue::Literal(parsed?)
                    } else {
                        UpdateValue::Literal(value_from_sqlparser(v)?)
                    }
                }
                // MS13 T4: 类型字面量 plan 期解析（决策 2）；裸字符串的强制解析
                // 在 UpdateExecutor 按目标列类型进行。
                Expr::TypedString { data_type, value } => {
                    use sqlparser::ast::{DataType, TimezoneInfo};
                    match data_type {
                        DataType::Date => UpdateValue::Literal(
                            crate::executor::datetime::parse_date(value)
                                .map(Value::Date)
                                .ok_or_else(|| {
                                    PlanError::ParseError(format!(
                                        "invalid DATE/TIMESTAMP literal: '{value}'"
                                    ))
                                })?,
                        ),
                        DataType::Datetime(_) | DataType::Timestamp(_, TimezoneInfo::None) => {
                            UpdateValue::Literal(
                                crate::executor::datetime::parse_timestamp(value)
                                    .map(Value::Timestamp)
                                    .ok_or_else(|| {
                                        PlanError::ParseError(format!(
                                            "invalid DATE/TIMESTAMP literal: '{value}'"
                                        ))
                                    })?,
                            )
                        }
                        _ => return Err(PlanError::UnsupportedValue),
                    }
                }
                Expr::Identifier(ident) => {
                    if ident.value.to_uppercase() == "NULL" {
                        UpdateValue::Literal(Value::Null)
                    } else {
                        // T8：列引用右值——经既有值表达式内核编译（未知列
                        // `ColumnNotFound`，索引按注册表列序），执行器对旧行
                        // 快照求值。
                        UpdateValue::Expression(
                            self.build_expression(&table_name, &assignment.value)?,
                        )
                    }
                }
                // T8：UPDATE 无子查询能力边界保持——显式点名而非落入表达式
                // 内核的泛化兜底。
                Expr::Subquery(_) | Expr::InSubquery { .. } | Expr::Exists { .. } => {
                    return Err(PlanError::UnsupportedStatement("UPDATE SUBQUERY".into()))
                }
                // T8：其余形态（算术 / CAST / CASE / COALESCE / 标量函数等）
                // 经既有值表达式内核编译——聚合调用不在标量注册表，由内核
                // 既有 `UnsupportedExpression(函数名)` 通道点名拒绝（与 WHERE
                // 聚合同源）。
                _ => {
                    UpdateValue::Expression(self.build_expression(&table_name, &assignment.value)?)
                }
            };
            parsed_assignments.push(UpdateAssignment { column, value });
        }

        // MS63（D6/D7）：目标表 CHECK 约束编译装配（与 build_insert 单点形态
        // 同源）。无 CHECK 表装配空清单，节点与执行路径行为不变；编译失败
        // ＝ 语句计划期点名拒绝（零副作用）。
        let checks = self.compile_table_checks(&table_name.to_lowercase())?;

        Ok(PhysicalPlan::Update(UpdateNode {
            table_name,
            key,
            pk_probe,
            assignments: parsed_assignments,
            checks,
        }))
    }

    /// Build PhysicalPlan for DELETE statement
    ///
    /// Only supports primary key WHERE clause
    pub(crate) fn build_delete(
        &self,
        from: &sqlparser::ast::FromTable,
        selection: &Option<Expr>,
    ) -> Result<PhysicalPlan, PlanError> {
        // Extract table name from FromTable
        let table_with_joins = match from {
            sqlparser::ast::FromTable::WithFromKeyword(tables) => tables,
            sqlparser::ast::FromTable::WithoutKeyword(tables) => tables,
        };
        let table_name = extract_table_name(table_with_joins)?;
        // MS21 Iter005 (T5-c/D12)：视图只读（先于 validate_table，同 INSERT）。
        self.reject_view_write(&table_name)?;
        self.validate_table(&table_name)?;
        // MS20-T02: 附加库目标不再计划期拒绝（见 `build_insert`）。

        // change 2026-10-04-external-review-gaps T6：无 WHERE → 全表形态
        // （`key: None`，第一重门移除）；带 WHERE 维持既有 PK 等值提取链，
        // 第二重门文案与语义逐字节（一般谓词维持点名拒绝）。
        // MS31 Iteration 001（T5）：DML WHERE 定位键位占位符点名拒绝（与 UPDATE
        // 同因——定位键为计划期物化，参数值到执行期才可得）。
        if let Some(where_expr) = selection.as_ref() {
            reject_parameterized_key_clause("DELETE", where_expr)?;
        }
        // MS66（T15/D4）：定位键 + 探测值提取（与 UPDATE 同型，见上方注释）。
        let (key, pk_probe) = match selection.as_ref() {
            None => (None, None),
            Some(where_expr) => {
                let Some((key, probe)) =
                    self.extract_pk_probe_from_where(&table_name, where_expr)?
                else {
                    return Err(PlanError::ParseError(
                        "DELETE requires primary key equality in WHERE clause".into(),
                    ));
                };
                (Some(key), Some(probe))
            }
        };

        Ok(PhysicalPlan::Delete(DeleteNode {
            table_name,
            key,
            pk_probe,
        }))
    }
}

/// MS21 Iter003 (T3-b)：拒绝面文案的 ALTER 操作能力名（D14 点名形态）。
fn alter_operation_name(op: &sqlparser::ast::AlterTableOperation) -> String {
    match op {
        sqlparser::ast::AlterTableOperation::AddConstraint(_) => "ADD CONSTRAINT".into(),
        sqlparser::ast::AlterTableOperation::AddColumn { .. } => "ADD COLUMN".into(),
        sqlparser::ast::AlterTableOperation::DisableRowLevelSecurity => {
            "DISABLE ROW LEVEL SECURITY".into()
        }
        sqlparser::ast::AlterTableOperation::DisableRule { .. } => "DISABLE RULE".into(),
        sqlparser::ast::AlterTableOperation::DisableTrigger { .. } => "DISABLE TRIGGER".into(),
        sqlparser::ast::AlterTableOperation::DropConstraint { .. } => "DROP CONSTRAINT".into(),
        sqlparser::ast::AlterTableOperation::DropColumn { .. } => "DROP COLUMN".into(),
        sqlparser::ast::AlterTableOperation::DropPrimaryKey => "DROP PRIMARY KEY".into(),
        sqlparser::ast::AlterTableOperation::EnableAlwaysRule { .. } => "ENABLE ALWAYS RULE".into(),
        sqlparser::ast::AlterTableOperation::EnableAlwaysTrigger { .. } => {
            "ENABLE ALWAYS TRIGGER".into()
        }
        sqlparser::ast::AlterTableOperation::EnableReplicaRule { .. } => {
            "ENABLE REPLICA RULE".into()
        }
        sqlparser::ast::AlterTableOperation::EnableReplicaTrigger { .. } => {
            "ENABLE REPLICA TRIGGER".into()
        }
        sqlparser::ast::AlterTableOperation::EnableRowLevelSecurity => {
            "ENABLE ROW LEVEL SECURITY".into()
        }
        // MS65 Iter002（T8，Iter000 Review M2 同区修订）：RenameTable 已有提
        // 取臂，不再落兜底——死臂移除。
        _ => format!("{}", op),
    }
}

#[cfg(test)]
mod tests {
    use super::super::PlanBuilder;
    use crate::executor::{PhysicalPlan, UpdateValue, Value};
    use crate::parser::ast::parse_sql;

    #[test]
    fn test_build_insert() {
        let mut builder = PlanBuilder::new();
        builder.register_table("users", vec!["id".into(), "name".into()], "id");

        let sql = "INSERT INTO users (id, name) VALUES (1, 'Alice')";
        let stmts = parse_sql(sql).unwrap();
        let plan = builder.build_plan(&stmts[0]).unwrap();

        match plan {
            PhysicalPlan::Insert(node) => {
                assert_eq!(node.table_name, "users");
                assert_eq!(node.columns, vec!["id", "name"]);
                assert_eq!(node.values.len(), 1);
                assert_eq!(node.values[0].len(), 2);
                assert_eq!(node.values[0][0], Value::Int(1));
                assert_eq!(node.values[0][1], Value::String("Alice".to_string()));
            }
            _ => panic!("Expected Insert plan"),
        }
    }

    #[test]
    fn test_build_update() {
        let mut builder = PlanBuilder::new();
        builder.register_table("users", vec!["id".into(), "name".into()], "id");

        let sql = "UPDATE users SET name = 'Bob' WHERE id = 1";
        let stmts = parse_sql(sql).unwrap();
        let plan = builder.build_plan(&stmts[0]).unwrap();

        match plan {
            PhysicalPlan::Update(node) => {
                assert_eq!(node.table_name, "users");
                // change 2026-10-03-practical-core-gaps T8：节点多列化校准。
                assert_eq!(node.assignments.len(), 1);
                assert_eq!(node.assignments[0].column, "name");
                assert_eq!(
                    node.assignments[0].value,
                    UpdateValue::Literal(Value::String("Bob".to_string()))
                );
                let expected_key = Value::Int(1).to_key().unwrap();
                // T6：key 为 Option（Some = 定位行形态）。
                assert_eq!(node.key, Some(expected_key));
            }
            _ => panic!("Expected Update plan"),
        }
    }

    #[test]
    fn test_build_delete() {
        let mut builder = PlanBuilder::new();
        builder.register_table("users", vec!["id".into(), "name".into()], "id");

        let sql = "DELETE FROM users WHERE id = 1";
        let stmts = parse_sql(sql).unwrap();
        let plan = builder.build_plan(&stmts[0]).unwrap();

        match plan {
            PhysicalPlan::Delete(node) => {
                assert_eq!(node.table_name, "users");
                let expected_key = Value::Int(1).to_key().unwrap();
                // T6：key 为 Option（Some = 定位行形态）。
                assert_eq!(node.key, Some(expected_key));
            }
            _ => panic!("Expected Delete plan"),
        }
    }

    #[test]
    fn test_insert_multiple_rows() {
        let mut builder = PlanBuilder::new();
        builder.register_table("users", vec!["id".into(), "name".into()], "id");

        let sql = "INSERT INTO users (id, name) VALUES (1, 'Alice'), (2, 'Bob')";
        let stmts = parse_sql(sql).unwrap();
        let plan = builder.build_plan(&stmts[0]).unwrap();

        match plan {
            PhysicalPlan::Insert(node) => {
                assert_eq!(node.values.len(), 2);
                assert_eq!(
                    node.values[0],
                    vec![Value::Int(1), Value::String("Alice".to_string())]
                );
                assert_eq!(
                    node.values[1],
                    vec![Value::Int(2), Value::String("Bob".to_string())]
                );
            }
            _ => panic!("Expected Insert plan"),
        }
    }

    // ---- MS20-T02 Iter001 (T4): INSERT ... SELECT 计划面 ----

    /// 无清单 INSERT SELECT：源以顶层上下文编译为子树，节点携带源宽度、
    /// 恒等位置映射与全宽 NULL 填充（无声明 DEFAULT）。
    #[test]
    fn test_insert_select_plan_shape() {
        use crate::executor::InsertSelectNode;
        let mut builder = PlanBuilder::new();
        builder.register_table("users", vec!["id".into(), "name".into()], "id");
        builder.register_table("src", vec!["a".into(), "b".into()], "a");

        let sql = "INSERT INTO users SELECT a, b FROM src";
        let stmts = parse_sql(sql).unwrap();
        let plan = builder.build_plan(&stmts[0]).unwrap();

        match plan {
            PhysicalPlan::InsertSelect(node) => {
                let InsertSelectNode {
                    table_name,
                    columns,
                    source,
                    source_width,
                    target_positions,
                    fill,
                    upsert,
                } = node;
                assert_eq!(table_name, "users");
                assert!(columns.is_empty(), "no list → identity mapping");
                assert_eq!(source_width, 2);
                assert_eq!(target_positions, vec![0, 1]);
                assert_eq!(fill, vec![Value::Null, Value::Null]);
                assert!(upsert.is_none());
                // 源子树是完整 SELECT 计划（DataScan/Scan 形态），非空。
                assert!(matches!(
                    source.as_ref(),
                    PhysicalPlan::DataScan(_) | PhysicalPlan::Scan(_) | PhysicalPlan::Filter(_)
                ));
            }
            other => panic!("Expected InsertSelect plan, got {other:?}"),
        }
    }

    /// 子集重排列清单：位置映射按清单→表列（name→1，id→0）；省略位填充
    /// 落声明 DEFAULT。
    #[test]
    fn test_insert_select_column_mapping_subset_reorder() {
        let mut builder = PlanBuilder::new();
        builder.register_table("users", vec!["id".into(), "name".into()], "id");
        builder.register_table("src", vec!["a".into(), "b".into()], "a");

        let sql = "INSERT INTO users (name, id) SELECT b, a FROM src";
        let stmts = parse_sql(sql).unwrap();
        let plan = builder.build_plan(&stmts[0]).unwrap();

        match plan {
            PhysicalPlan::InsertSelect(node) => {
                assert_eq!(node.columns, vec!["name".to_string(), "id".to_string()]);
                assert_eq!(node.target_positions, vec![1, 0]);
                assert_eq!(node.source_width, 2);
                // 省略位无（全列清单）——fill 仍为表宽全 NULL。
                assert_eq!(node.fill, vec![Value::Null, Value::Null]);
            }
            other => panic!("Expected InsertSelect plan, got {other:?}"),
        }
    }

    /// 带声明 DEFAULT 的省略位：fill 按表列声明（x DEFAULT 7 → Int(7)）。
    #[test]
    fn test_insert_select_fill_uses_declared_defaults() {
        let mut builder = PlanBuilder::new();
        builder.register_table("d", vec!["id".into(), "x".into()], "id");
        builder.set_table_defaults("d", vec![None, Some(Value::Int(7))]);
        builder.register_table("src", vec!["a".into()], "a");

        let sql = "INSERT INTO d (id) SELECT a FROM src";
        let stmts = parse_sql(sql).unwrap();
        let plan = builder.build_plan(&stmts[0]).unwrap();

        match plan {
            PhysicalPlan::InsertSelect(node) => {
                assert_eq!(node.target_positions, vec![0]);
                assert_eq!(node.source_width, 1);
                assert_eq!(node.fill, vec![Value::Null, Value::Int(7)]);
            }
            other => panic!("Expected InsertSelect plan, got {other:?}"),
        }
    }

    /// 宽度不符计划期拒绝：清单数与源宽度、表宽与源宽度两形态（空源同样
    /// 成立——宽度来自计划而非行）。
    #[test]
    fn test_insert_select_width_mismatch_rejected() {
        let mut builder = PlanBuilder::new();
        builder.register_table("users", vec!["id".into(), "name".into()], "id");
        builder.register_table("src", vec!["a".into(), "b".into()], "a");

        // 清单 1 列 vs 源 2 列。
        let stmts = parse_sql("INSERT INTO users (id) SELECT a, b FROM src").unwrap();
        let err = builder.build_plan(&stmts[0]).unwrap_err().to_string();
        assert!(
            err.contains("expects 1 values, got 2"),
            "list-vs-source width mismatch must be named, got: {err}"
        );

        // 无清单：表 2 列 vs 源 1 列。
        let mut builder = PlanBuilder::new();
        builder.register_table("users", vec!["id".into(), "name".into()], "id");
        builder.register_table("src", vec!["a".into()], "a");
        let stmts = parse_sql("INSERT INTO users SELECT a FROM src").unwrap();
        let err = builder.build_plan(&stmts[0]).unwrap_err().to_string();
        assert!(
            err.contains("expects 2 values, got 1"),
            "table-vs-source width mismatch must be named, got: {err}"
        );
    }

    /// 未知目标列计划期拒绝（ColumnNotFound，与 VALUES 通道同面）。
    #[test]
    fn test_insert_select_unknown_column_rejected() {
        let mut builder = PlanBuilder::new();
        builder.register_table("users", vec!["id".into(), "name".into()], "id");
        builder.register_table("src", vec!["a".into()], "a");

        let stmts = parse_sql("INSERT INTO users (nope) SELECT a FROM src").unwrap();
        let err = builder.build_plan(&stmts[0]).unwrap_err().to_string();
        assert!(
            err.contains("Column not found: nope"),
            "unknown list column must be named, got: {err}"
        );
    }

    /// 重复目标列计划期拒绝（与 VALUES 通道同文案）。
    #[test]
    fn test_insert_select_duplicate_column_rejected() {
        let mut builder = PlanBuilder::new();
        builder.register_table("users", vec!["id".into(), "name".into()], "id");
        builder.register_table("src", vec!["a".into(), "b".into()], "a");

        let stmts = parse_sql("INSERT INTO users (id, id) SELECT a, b FROM src").unwrap();
        let err = builder.build_plan(&stmts[0]).unwrap_err().to_string();
        assert!(
            err.contains("Duplicate column 'id' in INSERT column list"),
            "duplicate list column must be named, got: {err}"
        );
    }

    /// 空源结构合法：LIMIT 0 源计划期通过（宽度来自计划，零行是运行期形态）。
    #[test]
    fn test_insert_select_empty_source_structurally_valid() {
        let mut builder = PlanBuilder::new();
        builder.register_table("users", vec!["id".into(), "name".into()], "id");
        builder.register_table("src", vec!["a".into(), "b".into()], "a");

        let sql = "INSERT INTO users SELECT a, b FROM src LIMIT 0";
        let stmts = parse_sql(sql).unwrap();
        let plan = builder.build_plan(&stmts[0]).unwrap();
        match plan {
            PhysicalPlan::InsertSelect(node) => {
                assert_eq!(node.source_width, 2);
                assert_eq!(node.target_positions, vec![0, 1]);
            }
            other => panic!("Expected InsertSelect plan, got {other:?}"),
        }
    }

    /// REPLACE INTO ... SELECT 与 ON CONFLICT ... SELECT 复用既有仲裁/动作
    /// 解析（build_upsert_action）。
    #[test]
    fn test_insert_select_replace_and_conflict_arbiter() {
        use crate::executor::{ConflictAction, ConflictArbiter, InsertSelectNode};
        use crate::storage::page_format::ColumnType;
        let mut builder = PlanBuilder::new();
        builder.register_table("users", vec!["id".into(), "name".into()], "id");
        builder.set_pk_column_type("users", ColumnType::Int);
        builder.register_table("src", vec!["a".into(), "b".into()], "a");

        let sql = "REPLACE INTO users SELECT a, b FROM src";
        let stmts = parse_sql(sql).unwrap();
        match builder.build_plan(&stmts[0]).unwrap() {
            PhysicalPlan::InsertSelect(InsertSelectNode {
                upsert: Some((arbiter, action)),
                ..
            }) => {
                assert!(matches!(arbiter, ConflictArbiter::All));
                assert!(matches!(action, ConflictAction::Replace));
            }
            other => panic!("Expected InsertSelect with Replace, got {other:?}"),
        }

        let sql = "INSERT INTO users SELECT a, b FROM src ON CONFLICT (id) DO NOTHING";
        let stmts = parse_sql(sql).unwrap();
        match builder.build_plan(&stmts[0]).unwrap() {
            PhysicalPlan::InsertSelect(InsertSelectNode {
                upsert: Some((arbiter, action)),
                ..
            }) => {
                assert!(matches!(arbiter, ConflictArbiter::Column(0)));
                assert!(matches!(action, ConflictAction::DoNothing));
            }
            other => panic!("Expected InsertSelect with DO NOTHING, got {other:?}"),
        }
    }
}
