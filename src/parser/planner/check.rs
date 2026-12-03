//! CHECK 约束编译单元（MS63 Iteration 000 / design D3、D6）
//!
//! 职责：把持久化的约束表达式文本编译为可对全宽行三值求值的
//! [`CompiledCheck`]。文本先按视图先例（`query.rs` 用时重解析同源）以
//! `SELECT <expr>` 形态重解析取回 AST，语法域 walker 在编译前点名拒绝
//! 四类不可支持形态（子查询、非确定性函数 `NOW`、占位符全部形态、非目标
//! 表限定列引用——D3），目标表自身限定引用降为裸列名后交 `build_where`
//! 编译（比较/AND/OR/IN/BETWEEN/LIKE/IS NULL 谓词内核，操作数经
//! `build_expression` 编译——既有错误合同不变：未知列 42703、其余
//! `UnsupportedExpression` 能力名 0A000）。SQL 层不可达的损坏文本（仅可能
//! 由 sqlparser 升级引入，design D12）走 [`PlanError::CheckConstraintBroken`]。

use super::PlanBuilder;
use crate::executor::CompiledCheck;
use crate::parser::error::PlanError;
use crate::storage::page_format::ColumnType;
use sqlparser::ast::Expr;

/// 语法域四类能力名（D3 / proposal 裁定 3）。全部走既有
/// `UnsupportedExpression` 能力名通道（Display 前缀 + 0A000 分类不变）。
const REJECT_SUBQUERY: &str = "CHECK SUBQUERY";
const REJECT_NOW: &str = "CHECK NONDETERMINISTIC FUNCTION NOW";
const REJECT_PLACEHOLDER: &str = "CHECK PLACEHOLDER";
const REJECT_FOREIGN_QUALIFIER: &str = "CHECK FOREIGN TABLE REFERENCE";

impl PlanBuilder {
    /// 把一条 CHECK 约束表达式文本编译为 [`CompiledCheck`]。
    ///
    /// - `table_name`：目标表名（小写归一；调用方必须已把该表列名清单注册进
    ///   `self.tables`——建表臂为语句级临时注册，写路径由 `register_table`
    ///   注入）。
    /// - `columns`：目标表全列清单（列名 + 声明类型），`referenced_columns`
    ///   按此定位列位。
    /// - `name`：约束名（用户名或 D1 自动名，由调用方消歧后传入）。
    /// - `expr_text`：约束表达式文本（建表期取自 `Expr::to_string()`，视图
    ///   先例同源）。
    ///
    /// 编译面：`SELECT <expr>` 重解析（视图先例同源）→ 语法域 walker（D3
    /// 四类点名拒绝 + 目标表限定引用降裸列名 + 引用列位收集）→
    /// `build_where` 谓词编译（比较/AND/OR/IN/BETWEEN/LIKE/IS NULL 内核；
    /// 操作数经 `build_expression` 编译——未知列 42703、其余既有错误合同
    /// 不变）。损坏文本走 [`PlanError::CheckConstraintBroken`] 点名约束与表。
    pub(crate) fn compile_check(
        &self,
        table_name: &str,
        columns: &[(String, ColumnType)],
        name: &str,
        expr_text: &str,
    ) -> Result<CompiledCheck, PlanError> {
        let broken = |reason: String| {
            PlanError::CheckConstraintBroken(format!(
                "CHECK constraint '{name}' on table '{table_name}': {reason}"
            ))
        };
        let sql = format!("SELECT {expr_text}");
        let statements = crate::parser::ast::parse_sql(&sql)
            .map_err(|e| broken(format!("cannot re-parse expression text: {e}")))?;
        let expr = extract_projection_expr(&statements)
            .ok_or_else(|| broken("cannot re-parse expression text (unexpected statement shape)".to_string()))?;

        let column_names: Vec<&str> = columns.iter().map(|(n, _)| n.as_str()).collect();
        let mut referenced: Vec<usize> = Vec::new();
        let rewritten = walk_check_expr(
            &expr,
            table_name,
            &column_names,
            &mut referenced,
        )?;
        // WHERE 谓词编译内核（三值求值语义同源）；操作数经 build_expression
        // 编译，未知列 → ColumnNotFound（42703）等既有合同不变。
        let predicate = self.build_where(table_name, &rewritten)?;
        Ok(CompiledCheck {
            name: name.to_string(),
            referenced_columns: referenced,
            predicate,
        })
    }
}

impl PlanBuilder {
    /// MS63（D6）：编译目标表的全部 CHECK 约束（写路径装配单点——
    /// `build_insert` 消费，INSERT 与 UPSERT 声明流程共用）。
    ///
    /// - 无注入 / 空清单 → 空产物（无 CHECK 表路径零开销、行为不变）。
    /// - 列名取 `register_table` 通道，声明类型取 `set_table_column_types`
    ///   通道（`register_table_schema` 同语句注入）；类型通道缺失（直呼
    ///   builder 的测试形态）以 String 声明兜底——编译只消费列名，类型不
    ///   参与编译。
    /// - 任一条编译失败即整语句计划期点名拒绝（损坏文本走
    ///   `CheckConstraintBroken`，语法域/未知列走既有合同）。
    pub(crate) fn compile_table_checks(
        &self,
        table_key: &str,
    ) -> Result<Vec<CompiledCheck>, PlanError> {
        let Some(stored) = self.table_checks.get(table_key) else {
            return Ok(Vec::new());
        };
        if stored.is_empty() {
            return Ok(Vec::new());
        }
        let empty: Vec<(String, ColumnType)> = Vec::new();
        let names = self.tables.get(table_key);
        let types = self.table_column_types.get(table_key);
        let columns: Vec<(String, ColumnType)> = names
            .map(|cols| {
                cols.iter()
                    .enumerate()
                    .map(|(i, name)| {
                        (
                            name.clone(),
                            types
                                .and_then(|t| t.get(i).cloned())
                                .unwrap_or(ColumnType::String(255)),
                        )
                    })
                    .collect()
            })
            .unwrap_or(empty);
        let mut compiled = Vec::with_capacity(stored.len());
        for check in stored {
            compiled.push(self.compile_check(table_key, &columns, &check.name, &check.expr)?);
        }
        Ok(compiled)
    }
}

/// 从 `SELECT <expr>` 重解析产物取回投影表达式。任何非单投影项 `UnnamedExpr`
/// 的形态都视为损坏文本（SQL 层不可达——DDL 期编译通过才持久化）。
fn extract_projection_expr(statements: &[sqlparser::ast::Statement]) -> Option<Expr> {
    use sqlparser::ast::{SelectItem, SetExpr, Statement};
    if statements.len() != 1 {
        return None;
    }
    let Statement::Query(query) = &statements[0] else {
        return None;
    };
    let SetExpr::Select(select) = query.body.as_ref() else {
        return None;
    };
    if select.projection.len() != 1 {
        return None;
    }
    match &select.projection[0] {
        SelectItem::UnnamedExpr(expr) => Some(expr.clone()),
        _ => None,
    }
}

/// MS63 Iter003（DROP COLUMN 存活判定的降级路径，design D12）：parse-only
/// 名字收集——`compile_check` 失败（SQL 层不可达的损坏文本）时按名判定。
/// 永不拒绝、不改写：只收集裸标识符与目标表自限定两段限定标识符的名字
/// （小写归一、去重），调用方据其判定是否引用被删列。外表限定引用不收集
/// （与 walker 的拒绝面一致——保留该约束维持既有写期失败语义）。重解析
/// 失败返回 `None`——调用方视同引用被删列（移除）：不可解析文本永不再可
/// 编译，保留只会让该表写入永久被拒而无执行价值。
pub(crate) fn parse_only_check_column_names(
    table_name: &str,
    expr_text: &str,
) -> Option<Vec<String>> {
    let sql = format!("SELECT {expr_text}");
    let statements = crate::parser::ast::parse_sql(&sql).ok()?;
    let expr = extract_projection_expr(&statements)?;
    let mut names = Vec::new();
    collect_check_names(&expr, table_name, &mut names);
    Some(names)
}

/// [`parse_only_check_column_names`] 的极简递归收集器：常见容器变体逐子
/// 表达式下钻，其余形态（叶子与未列举容器）原样跳过。与语法域 walker
/// （[`walk_check_expr`]）无共享逻辑——这里只收名字，不拒绝、不改写。
fn collect_check_names(expr: &Expr, table_name: &str, names: &mut Vec<String>) {
    match expr {
        Expr::Identifier(ident) => push_check_name(names, &ident.value),
        Expr::CompoundIdentifier(parts) if parts.len() == 2 => {
            if parts[0].value.eq_ignore_ascii_case(table_name) {
                push_check_name(names, &parts[1].value);
            }
        }
        Expr::BinaryOp { left, right, .. } => {
            collect_check_names(left, table_name, names);
            collect_check_names(right, table_name, names);
        }
        Expr::UnaryOp { expr: inner, .. } => collect_check_names(inner, table_name, names),
        Expr::Nested(inner) => collect_check_names(inner, table_name, names),
        Expr::IsFalse(inner)
        | Expr::IsNotFalse(inner)
        | Expr::IsTrue(inner)
        | Expr::IsNotTrue(inner)
        | Expr::IsNull(inner)
        | Expr::IsNotNull(inner)
        | Expr::IsUnknown(inner)
        | Expr::IsNotUnknown(inner) => collect_check_names(inner, table_name, names),
        Expr::IsDistinctFrom(a, b) | Expr::IsNotDistinctFrom(a, b) => {
            collect_check_names(a, table_name, names);
            collect_check_names(b, table_name, names);
        }
        Expr::InList {
            expr: inner, list, ..
        } => {
            collect_check_names(inner, table_name, names);
            for item in list {
                collect_check_names(item, table_name, names);
            }
        }
        Expr::Between {
            expr: inner,
            low,
            high,
            ..
        } => {
            collect_check_names(inner, table_name, names);
            collect_check_names(low, table_name, names);
            collect_check_names(high, table_name, names);
        }
        Expr::Like {
            expr: inner,
            pattern,
            ..
        }
        | Expr::ILike {
            expr: inner,
            pattern,
            ..
        }
        | Expr::SimilarTo {
            expr: inner,
            pattern,
            ..
        } => {
            collect_check_names(inner, table_name, names);
            collect_check_names(pattern, table_name, names);
        }
        Expr::RLike { expr: inner, .. } => collect_check_names(inner, table_name, names),
        Expr::Function(function) => {
            for arg in &function.args {
                if let sqlparser::ast::FunctionArg::Unnamed(sqlparser::ast::FunctionArgExpr::Expr(
                    inner,
                )) = arg
                {
                    collect_check_names(inner, table_name, names);
                }
            }
        }
        Expr::Case {
            operand,
            conditions,
            results,
            else_result,
        } => {
            if let Some(inner) = operand {
                collect_check_names(inner, table_name, names);
            }
            for item in conditions {
                collect_check_names(item, table_name, names);
            }
            for item in results {
                collect_check_names(item, table_name, names);
            }
            if let Some(inner) = else_result {
                collect_check_names(inner, table_name, names);
            }
        }
        Expr::Cast { expr: inner, .. }
        | Expr::TryCast { expr: inner, .. }
        | Expr::SafeCast { expr: inner, .. }
        | Expr::Ceil { expr: inner, .. }
        | Expr::Floor { expr: inner, .. }
        | Expr::Extract { expr: inner, .. }
        | Expr::Position { expr: inner, .. }
        | Expr::Collate { expr: inner, .. } => {
            collect_check_names(inner, table_name, names)
        }
        Expr::Tuple(items) => {
            for item in items {
                collect_check_names(item, table_name, names);
            }
        }
        _ => {}
    }
}

/// 名字小写归一入集（去重；与 [`column_index_of`] 同比较规则）。
fn push_check_name(names: &mut Vec<String>, value: &str) {
    let lowered = value.to_lowercase();
    if !names.contains(&lowered) {
        names.push(lowered);
    }
}

/// 语法域 walker（D3）：递归预遍历重解析产物。
///
/// - 点名拒绝：子查询三形态 + 数组子查询、函数名 `NOW`（按函数名单点）、
///   占位符全部形态、非目标表限定列引用。
/// - 改写：目标表自身限定引用 `t.col`（`t == 目标表名`）降为裸列名。
/// - 收集：表达式引用的表列位（升序去重，交由调用方顺序保持）。
///
/// 未知列名不在此拒绝——交既有编译面以 `ColumnNotFound`（42703）点名。
/// walker 覆盖全部携带子表达式的变体；不带子表达式的叶子（字面量、类型
/// 字面量、通配符等）原样保留。
fn walk_check_expr(
    expr: &Expr,
    table_name: &str,
    column_names: &[&str],
    referenced: &mut Vec<usize>,
) -> Result<Expr, PlanError> {
    // 局部简写：递归子表达式（语法域违规立即上抛）。
    let w = |e: &Expr, referenced: &mut Vec<usize>| -> Result<Expr, PlanError> {
        walk_check_expr(e, table_name, column_names, referenced)
    };
    let rewrite_many = |exprs: &[Expr], referenced: &mut Vec<usize>| -> Result<Vec<Expr>, PlanError> {
        exprs.iter().map(|e| w(e, referenced)).collect()
    };
    let reject = |cap: &str| Err(PlanError::UnsupportedExpression(cap.to_string()));
    match expr {
        // —— 列引用：收集列位；目标表限定引用降为裸列名 ——
        Expr::Identifier(ident) => {
            if let Some(idx) = column_index_of(column_names, &ident.value) {
                if !referenced.contains(&idx) {
                    referenced.push(idx);
                }
            }
            Ok(expr.clone())
        }
        Expr::CompoundIdentifier(parts) => match parts.len() {
            2 => {
                let qualifier = &parts[0].value;
                if qualifier.eq_ignore_ascii_case(table_name) {
                    let column = &parts[1];
                    if let Some(idx) = column_index_of(column_names, &column.value) {
                        if !referenced.contains(&idx) {
                            referenced.push(idx);
                        }
                    }
                    Ok(Expr::Identifier(column.clone()))
                } else {
                    reject(REJECT_FOREIGN_QUALIFIER)
                }
            }
            // 目标表为扁平名：三段及以上限定必属外部引用（`db.t.col` 等）。
            _ => reject(REJECT_FOREIGN_QUALIFIER),
        },
        // —— D3 点名拒绝形态 ——
        Expr::Subquery(_)
        | Expr::Exists { .. }
        | Expr::InSubquery { .. }
        | Expr::ArraySubquery(_) => reject(REJECT_SUBQUERY),
        Expr::Function(function) => {
            // 函数名单点（D3）：NOW。名字按扁平名小写比较。
            let fname = crate::parser::ast::object_name_to_table_name(&function.name);
            if fname.eq_ignore_ascii_case("now") {
                return reject(REJECT_NOW);
            }
            let mut new_function = function.clone();
            for arg in new_function.args.iter_mut() {
                let inner = match arg {
                    sqlparser::ast::FunctionArg::Unnamed(inner) => inner,
                    sqlparser::ast::FunctionArg::Named { arg, .. } => arg,
                };
                if let sqlparser::ast::FunctionArgExpr::Expr(e) = inner {
                    *e = w(e, referenced)?;
                }
            }
            if let Some(filter) = new_function.filter.as_mut() {
                **filter = w(filter, referenced)?;
            }
            Ok(Expr::Function(new_function))
        }
        Expr::Value(value) => {
            if matches!(value, sqlparser::ast::Value::Placeholder(_)) {
                return reject(REJECT_PLACEHOLDER);
            }
            Ok(expr.clone())
        }
        Expr::IntroducedString { introducer, value } => {
            if matches!(value, sqlparser::ast::Value::Placeholder(_)) {
                return reject(REJECT_PLACEHOLDER);
            }
            Ok(Expr::IntroducedString {
                introducer: introducer.clone(),
                value: value.clone(),
            })
        }
        // —— 容器：逐子表达式递归重建 ——
        Expr::JsonAccess { left, operator, right } => Ok(Expr::JsonAccess {
            left: Box::new(w(left, referenced)?),
            operator: operator.clone(),
            right: Box::new(w(right, referenced)?),
        }),
        Expr::CompositeAccess { expr: inner, key } => Ok(Expr::CompositeAccess {
            expr: Box::new(w(inner, referenced)?),
            key: key.clone(),
        }),
        Expr::IsFalse(inner) => Ok(Expr::IsFalse(Box::new(w(inner, referenced)?))),
        Expr::IsNotFalse(inner) => Ok(Expr::IsNotFalse(Box::new(w(inner, referenced)?))),
        Expr::IsTrue(inner) => Ok(Expr::IsTrue(Box::new(w(inner, referenced)?))),
        Expr::IsNotTrue(inner) => Ok(Expr::IsNotTrue(Box::new(w(inner, referenced)?))),
        Expr::IsNull(inner) => Ok(Expr::IsNull(Box::new(w(inner, referenced)?))),
        Expr::IsNotNull(inner) => Ok(Expr::IsNotNull(Box::new(w(inner, referenced)?))),
        Expr::IsUnknown(inner) => Ok(Expr::IsUnknown(Box::new(w(inner, referenced)?))),
        Expr::IsNotUnknown(inner) => Ok(Expr::IsNotUnknown(Box::new(w(inner, referenced)?))),
        Expr::IsDistinctFrom(a, b) => Ok(Expr::IsDistinctFrom(
            Box::new(w(a, referenced)?),
            Box::new(w(b, referenced)?),
        )),
        Expr::IsNotDistinctFrom(a, b) => Ok(Expr::IsNotDistinctFrom(
            Box::new(w(a, referenced)?),
            Box::new(w(b, referenced)?),
        )),
        Expr::InList {
            expr: inner,
            list,
            negated,
        } => Ok(Expr::InList {
            expr: Box::new(w(inner, referenced)?),
            list: rewrite_many(list, referenced)?,
            negated: *negated,
        }),
        Expr::InUnnest {
            expr: inner,
            array_expr,
            negated,
        } => Ok(Expr::InUnnest {
            expr: Box::new(w(inner, referenced)?),
            array_expr: Box::new(w(array_expr, referenced)?),
            negated: *negated,
        }),
        Expr::Between {
            expr: inner,
            negated,
            low,
            high,
        } => Ok(Expr::Between {
            expr: Box::new(w(inner, referenced)?),
            negated: *negated,
            low: Box::new(w(low, referenced)?),
            high: Box::new(w(high, referenced)?),
        }),
        Expr::BinaryOp { left, op, right } => Ok(Expr::BinaryOp {
            left: Box::new(w(left, referenced)?),
            op: op.clone(),
            right: Box::new(w(right, referenced)?),
        }),
        Expr::Like {
            negated,
            expr: inner,
            pattern,
            escape_char,
        } => Ok(Expr::Like {
            negated: *negated,
            expr: Box::new(w(inner, referenced)?),
            pattern: Box::new(w(pattern, referenced)?),
            escape_char: *escape_char,
        }),
        Expr::ILike {
            negated,
            expr: inner,
            pattern,
            escape_char,
        } => Ok(Expr::ILike {
            negated: *negated,
            expr: Box::new(w(inner, referenced)?),
            pattern: Box::new(w(pattern, referenced)?),
            escape_char: *escape_char,
        }),
        Expr::SimilarTo {
            negated,
            expr: inner,
            pattern,
            escape_char,
        } => Ok(Expr::SimilarTo {
            negated: *negated,
            expr: Box::new(w(inner, referenced)?),
            pattern: Box::new(w(pattern, referenced)?),
            escape_char: *escape_char,
        }),
        Expr::RLike {
            negated,
            expr: inner,
            pattern,
            regexp,
        } => Ok(Expr::RLike {
            negated: *negated,
            expr: Box::new(w(inner, referenced)?),
            pattern: Box::new(w(pattern, referenced)?),
            regexp: *regexp,
        }),
        Expr::AnyOp {
            left,
            compare_op,
            right,
        }
        | Expr::AllOp {
            left,
            compare_op,
            right,
        } => {
            let rebuilt_left = w(left, referenced)?;
            let rebuilt_right = w(right, referenced)?;
            let is_any = matches!(expr, Expr::AnyOp { .. });
            Ok(if is_any {
                Expr::AnyOp {
                    left: Box::new(rebuilt_left),
                    compare_op: compare_op.clone(),
                    right: Box::new(rebuilt_right),
                }
            } else {
                Expr::AllOp {
                    left: Box::new(rebuilt_left),
                    compare_op: compare_op.clone(),
                    right: Box::new(rebuilt_right),
                }
            })
        }
        Expr::UnaryOp { op, expr: inner } => Ok(Expr::UnaryOp {
            op: op.clone(),
            expr: Box::new(w(inner, referenced)?),
        }),
        Expr::Convert {
            expr: inner,
            data_type,
            charset,
            target_before_value,
        } => Ok(Expr::Convert {
            expr: Box::new(w(inner, referenced)?),
            data_type: data_type.clone(),
            charset: charset.clone(),
            target_before_value: *target_before_value,
        }),
        Expr::Cast {
            expr: inner,
            data_type,
            format,
        } => Ok(Expr::Cast {
            expr: Box::new(w(inner, referenced)?),
            data_type: data_type.clone(),
            format: format.clone(),
        }),
        Expr::TryCast {
            expr: inner,
            data_type,
            format,
        } => Ok(Expr::TryCast {
            expr: Box::new(w(inner, referenced)?),
            data_type: data_type.clone(),
            format: format.clone(),
        }),
        Expr::SafeCast {
            expr: inner,
            data_type,
            format,
        } => Ok(Expr::SafeCast {
            expr: Box::new(w(inner, referenced)?),
            data_type: data_type.clone(),
            format: format.clone(),
        }),
        Expr::AtTimeZone {
            timestamp,
            time_zone,
        } => Ok(Expr::AtTimeZone {
            timestamp: Box::new(w(timestamp, referenced)?),
            time_zone: time_zone.clone(),
        }),
        Expr::Extract { field, expr: inner } => Ok(Expr::Extract {
            field: field.clone(),
            expr: Box::new(w(inner, referenced)?),
        }),
        Expr::Ceil { expr: inner, field } => Ok(Expr::Ceil {
            expr: Box::new(w(inner, referenced)?),
            field: field.clone(),
        }),
        Expr::Floor { expr: inner, field } => Ok(Expr::Floor {
            expr: Box::new(w(inner, referenced)?),
            field: field.clone(),
        }),
        Expr::Position { expr: inner, r#in } => Ok(Expr::Position {
            expr: Box::new(w(inner, referenced)?),
            r#in: Box::new(w(r#in, referenced)?),
        }),
        Expr::Substring {
            expr: inner,
            substring_from,
            substring_for,
            special,
        } => Ok(Expr::Substring {
            expr: Box::new(w(inner, referenced)?),
            substring_from: substring_from
                .as_ref()
                .map(|e| w(e, referenced))
                .transpose()?
                .map(Box::new),
            substring_for: substring_for
                .as_ref()
                .map(|e| w(e, referenced))
                .transpose()?
                .map(Box::new),
            special: *special,
        }),
        Expr::Trim {
            expr: inner,
            trim_where,
            trim_what,
            trim_characters,
        } => Ok(Expr::Trim {
            expr: Box::new(w(inner, referenced)?),
            trim_where: trim_where.clone(),
            trim_what: trim_what
                .as_ref()
                .map(|e| w(e, referenced))
                .transpose()?
                .map(Box::new),
            trim_characters: trim_characters
                .as_ref()
                .map(|list| rewrite_many(list, referenced))
                .transpose()?,
        }),
        Expr::Overlay {
            expr: inner,
            overlay_what,
            overlay_from,
            overlay_for,
        } => Ok(Expr::Overlay {
            expr: Box::new(w(inner, referenced)?),
            overlay_what: Box::new(w(overlay_what, referenced)?),
            overlay_from: Box::new(w(overlay_from, referenced)?),
            overlay_for: overlay_for
                .as_ref()
                .map(|e| w(e, referenced))
                .transpose()?
                .map(Box::new),
        }),
        Expr::Collate {
            expr: inner,
            collation,
        } => Ok(Expr::Collate {
            expr: Box::new(w(inner, referenced)?),
            collation: collation.clone(),
        }),
        Expr::Nested(inner) => Ok(Expr::Nested(Box::new(w(inner, referenced)?))),
        Expr::MapAccess { column, keys } => Ok(Expr::MapAccess {
            column: Box::new(w(column, referenced)?),
            keys: rewrite_many(keys, referenced)?,
        }),
        Expr::AggregateExpressionWithFilter { expr: inner, filter } => {
            Ok(Expr::AggregateExpressionWithFilter {
                expr: Box::new(w(inner, referenced)?),
                filter: Box::new(w(filter, referenced)?),
            })
        }
        Expr::Case {
            operand,
            conditions,
            results,
            else_result,
        } => Ok(Expr::Case {
            operand: operand
                .as_ref()
                .map(|e| w(e, referenced))
                .transpose()?
                .map(Box::new),
            conditions: rewrite_many(conditions, referenced)?,
            results: rewrite_many(results, referenced)?,
            else_result: else_result
                .as_ref()
                .map(|e| w(e, referenced))
                .transpose()?
                .map(Box::new),
        }),
        Expr::Tuple(items) => Ok(Expr::Tuple(rewrite_many(items, referenced)?)),
        Expr::Named { expr: inner, name } => Ok(Expr::Named {
            expr: Box::new(w(inner, referenced)?),
            name: name.clone(),
        }),
        Expr::ArrayIndex { obj, indexes } => Ok(Expr::ArrayIndex {
            obj: Box::new(w(obj, referenced)?),
            indexes: rewrite_many(indexes, referenced)?,
        }),
        Expr::OuterJoin(inner) => Ok(Expr::OuterJoin(Box::new(w(inner, referenced)?))),
        // —— 编译面必拒的聚合/窗口/构造形态：walker 原样保留（内部不可能
        // 编译成功，隐藏的语法域违规随之一起被编译面点名拒绝）——
        Expr::ListAgg(_)
        | Expr::ArrayAgg(_)
        | Expr::GroupingSets(_)
        | Expr::Cube(_)
        | Expr::Rollup(_)
        | Expr::Struct { .. }
        | Expr::Array(_)
        | Expr::Interval(_)
        | Expr::MatchAgainst { .. }
        | Expr::Wildcard
        | Expr::QualifiedWildcard(_)
        | Expr::TypedString { .. } => Ok(expr.clone()),
    }
}

/// 列位查找（列名小写归一；清单本身已小写归一，比较用 `to_lowercase` 与
/// `build_expression` 既有解析同规则）。未命中返回 `None`——交编译面按
/// `ColumnNotFound` 点名。
fn column_index_of(column_names: &[&str], name: &str) -> Option<usize> {
    let lowered = name.to_lowercase();
    column_names
        .iter()
        .position(|c| c.to_lowercase() == lowered)
}

#[cfg(test)]
mod tests {
    use super::PlanBuilder;
    use crate::executor::CompiledCheck;
    use crate::executor::Ternary;
    use crate::executor::Value;
    use crate::parser::error::PlanError;
    use crate::storage::page_format::ColumnType;

    /// 调用面合同（T2/T4 同形）：目标表列名清单先注册进 `self.tables`，
    /// `compile_check` 再编译。
    fn compile(
        table: &str,
        cols: &[(&str, ColumnType)],
        name: &str,
        text: &str,
    ) -> Result<CompiledCheck, PlanError> {
        let mut builder = PlanBuilder::new();
        let columns: Vec<(String, ColumnType)> = cols
            .iter()
            .map(|(n, t)| (n.to_string(), t.clone()))
            .collect();
        builder.register_table(
            table,
            columns.iter().map(|(n, _)| n.clone()).collect(),
            columns.first().map(|(n, _)| n.as_str()).unwrap_or(""),
        );
        builder.compile_check(table, &columns, name, text)
    }

    /// R7/S9 前置：合法谓词编译成功，三值求值语义正确（True/False/Unknown），
    /// 引用列位升序去重。
    #[test]
    fn compiles_predicate_and_evaluates_three_states() {
        let check = compile("t", &[("age", ColumnType::Int)], "t_age_check", "age > 0")
            .expect("legal CHECK predicate must compile");
        assert_eq!(check.name, "t_age_check");
        assert_eq!(check.referenced_columns, vec![0]);
        assert!(matches!(
            check.predicate.evaluate_ternary(&[Value::Int(5)]),
            Ok(Ternary::True)
        ));
        assert!(matches!(
            check.predicate.evaluate_ternary(&[Value::Int(-1)]),
            Ok(Ternary::False)
        ));
        assert!(matches!(
            check.predicate.evaluate_ternary(&[Value::Null]),
            Ok(Ternary::Unknown)
        ));
    }

    /// 引用列位升序去重：`a > 0 AND a < 5` 只记一次；`b + a > 0` 记 [0, 1]
    /// 按表列位序。
    #[test]
    fn referenced_columns_dedup_and_order() {
        let check = compile(
            "t",
            &[("a", ColumnType::Int), ("b", ColumnType::Int)],
            "chk",
            "a > 0 AND a < 5 AND b + a > 0",
        )
        .expect("multi-reference predicate must compile");
        assert_eq!(check.referenced_columns, vec![0, 1]);
    }

    /// 目标表自身限定引用降为裸列名后编译（guidance #3）。
    #[test]
    fn target_qualified_reference_is_rewritten() {
        let check = compile("t", &[("a", ColumnType::Int)], "chk", "t.a > 0")
            .expect("self-qualified reference must compile");
        assert_eq!(check.referenced_columns, vec![0]);
    }

    /// S9 四类语法域拒绝：子查询（IN 子查询文本形态）。
    #[test]
    fn subquery_form_rejected() {
        let err = compile("t", &[("a", ColumnType::Int)], "chk", "a IN (SELECT 1)")
            .expect_err("subquery must be rejected");
        assert!(
            err.to_string().contains("CHECK SUBQUERY"),
            "subquery rejection must name the capability: {err}"
        );
        assert_eq!(err.sqlstate(), "0A000");
    }

    /// S9：EXISTS 形态同面拒绝。
    #[test]
    fn exists_form_rejected() {
        let err = compile("t", &[("a", ColumnType::Int)], "chk", "EXISTS (SELECT 1)")
            .expect_err("EXISTS must be rejected");
        assert!(
            err.to_string().contains("CHECK SUBQUERY"),
            "EXISTS rejection must name the capability: {err}"
        );
    }

    /// S9：非确定性函数 NOW（嵌套在容器内同样拒绝）。
    #[test]
    fn now_function_rejected() {
        let err = compile("t", &[("a", ColumnType::Int)], "chk", "NOW() > x")
            .expect_err("NOW() must be rejected");
        assert!(
            err.to_string().contains("NOW"),
            "NOW rejection must name the capability: {err}"
        );
        let nested = compile(
            "t",
            &[("a", ColumnType::Int)],
            "chk",
            "YEAR(NOW()) > 2020",
        )
        .expect_err("NOW() nested in a function must be rejected");
        assert!(
            nested.to_string().contains("NOW"),
            "nested NOW rejection must name the capability: {nested}"
        );
    }

    /// S9：占位符全部形态（裸 `?` 与已编号 `$1`）在编译前拒绝。
    #[test]
    fn placeholder_forms_rejected() {
        for text in ["? > 0", "$1 > 0"] {
            let err = compile("t", &[("a", ColumnType::Int)], "chk", text)
                .expect_err("placeholder must be rejected");
            assert!(
                err.to_string().contains("CHECK PLACEHOLDER"),
                "{text}: rejection must name the capability: {err}"
            );
        }
    }

    /// S9：非目标表限定列引用拒绝。
    #[test]
    fn foreign_qualified_reference_rejected() {
        let err = compile("t", &[("a", ColumnType::Int)], "chk", "u.a > 0")
            .expect_err("foreign qualifier must be rejected");
        assert!(
            err.to_string().contains("FOREIGN TABLE REFERENCE"),
            "rejection must name the capability: {err}"
        );
    }

    /// 未知列名走既有编译面合同（42703 ColumnNotFound）。
    #[test]
    fn unknown_column_rejected_via_existing_contract() {
        let err = compile("t", &[("a", ColumnType::Int)], "chk", "zz > 0")
            .expect_err("unknown column must be rejected");
        assert!(
            matches!(err, PlanError::ColumnNotFound(ref c) if c == "zz"),
            "expected ColumnNotFound, got: {err:?}"
        );
        assert_eq!(err.sqlstate(), "42703");
    }

    /// 损坏文本（SQL 层不可达，design D12）走 CheckConstraintBroken 点名
    /// （约束名、表名在错误中），SQLSTATE 0A000。
    #[test]
    fn broken_text_rejected_with_named_constraint() {
        let err = compile("t", &[("age", ColumnType::Int)], "t_age_check", "age >")
            .expect_err("broken text must be rejected");
        assert!(
            matches!(err, PlanError::CheckConstraintBroken(ref m)
                if m.contains("t_age_check") && m.contains('t')),
            "broken-text rejection must name constraint and table: {err}"
        );
        assert_eq!(err.sqlstate(), "0A000");
    }

    /// 复合表达容器内的语法域违规同样被 walker 拦截（IN 列表项占位符——
    /// 否则经 build_expression 编译为参数表达式漏网）。
    #[test]
    fn placeholder_inside_in_list_rejected() {
        let err = compile("t", &[("a", ColumnType::Int)], "chk", "a IN (?, 5)")
            .expect_err("placeholder inside IN list must be rejected");
        assert!(
            err.to_string().contains("CHECK PLACEHOLDER"),
            "rejection must name the capability: {err}"
        );
    }
}
