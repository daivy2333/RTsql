//! PlanBuilder — 窗口函数调用检测、提取与窗口输出行表达式编译
//! （MS64 Iteration 000：排名函数 ROW_NUMBER / RANK / DENSE_RANK）。
//!
//! 000 的窗口名单 = {ROW_NUMBER, RANK, DENSE_RANK}；名单外 OVER 调用不进入
//! 本模块（聚合名 / 标量名 / 其余名沿既有通道逐字节不变）。范围外形态在
//! [`extract_window_call`] 计划期点名拒绝：命名窗口引用、显式帧子句、窗口
//! ORDER BY NULLS 限定词、嵌套窗口调用、带参排名调用。

use super::aggregate::is_aggregate_expr;
use super::PlanBuilder;
use crate::executor::WindowFuncKind;
use crate::executor::{
    check_scalar_function, is_scalar_function, ArithOp, BinaryArithExpression, CaseExpression,
    CastExpression, CoalesceExpression, ColumnExpression, ConstantExpression, ExpressionRef,
    FunctionExpression, Value,
};
use crate::parser::error::PlanError;
use crate::parser::value::value_from_sqlparser;
use sqlparser::ast::Expr;
use std::sync::Arc;

/// 注册进窗口清单的一个调用（分类期产物，窗口分支消费）。
///
/// `source` 是完整调用表达式：清单去重键（AST 相等 = 同值共享一个扩展列）
/// 与窗口行编译期引用解析键（按源表达式精确回查注册序号）。分区/排序键保持
/// AST 形态，由窗口分支经 `build_expression` 在输入形状上编译。
#[derive(Debug, Clone)]
pub(crate) struct WindowCall {
    pub kind: WindowFuncKind,
    pub source: Expr,
    pub partition_exprs: Vec<Expr>,
    /// 排序键（表达式, asc；`asc` 缺省 = true）。
    pub order_keys: Vec<(Expr, bool)>,
}

/// 000 窗口名单判定：`over` 存在且函数名 ∈ {ROW_NUMBER, RANK, DENSE_RANK}。
/// 名单外 OVER 调用（聚合名 / 标量名 / LAG / LEAD / 清单外名）返回 false，
/// 落入既有通道（000 零行为变化）。
pub(crate) fn is_window_function_call(expr: &Expr) -> bool {
    matches!(expr, Expr::Function(f) if f.over.is_some() && {
        matches!(
            f.name.to_string().to_uppercase().as_str(),
            "ROW_NUMBER" | "RANK" | "DENSE_RANK"
        )
    })
}

/// 表达式树内是否嵌套窗口调用（000 名单）。自顶向下递归；窗口调用节点即真
/// （不进入其窗口子句——嵌套形态在 `extract_window_call` 点名拒绝）；标量 /
/// 聚合调用下探实参（`upper(row_number() OVER ())` 同属嵌套面）；子查询是
/// 独立作用域，不下探。
pub(crate) fn contains_window_call(expr: &Expr) -> bool {
    match expr {
        Expr::Function(f) => {
            if is_window_function_call(expr) {
                return true;
            }
            f.args.iter().any(|arg| {
                matches!(
                    arg,
                    sqlparser::ast::FunctionArg::Unnamed(sqlparser::ast::FunctionArgExpr::Expr(e))
                        if contains_window_call(e)
                )
            })
        }
        Expr::BinaryOp { left, right, .. } => {
            contains_window_call(left) || contains_window_call(right)
        }
        Expr::UnaryOp { expr: inner, .. } => contains_window_call(inner),
        Expr::Nested(inner) => contains_window_call(inner),
        Expr::Cast { expr: inner, .. } => contains_window_call(inner),
        Expr::Case {
            operand,
            conditions,
            results,
            else_result,
        } => {
            operand.as_deref().is_some_and(contains_window_call)
                || conditions.iter().any(contains_window_call)
                || results.iter().any(contains_window_call)
                || else_result.as_deref().is_some_and(contains_window_call)
        }
        Expr::Trim {
            expr: inner,
            trim_what,
            ..
        } => contains_window_call(inner) || trim_what.as_deref().is_some_and(contains_window_call),
        Expr::Ceil { expr: inner, .. } | Expr::Floor { expr: inner, .. } => {
            contains_window_call(inner)
        }
        _ => false,
    }
}

/// 提取并校验一个窗口调用（调用点经 `is_window_function_call` 门控）。
///
/// 范围外形态计划期点名拒绝（ParseError → 42601）：
/// - 带参调用（排名函数无实参——静默忽略实参即静默错误结果）；
/// - `OVER <命名窗口>` 引用；
/// - 显式帧子句（001/002 的聚合窗口面）；
/// - 窗口 ORDER BY `NULLS FIRST/LAST`（与既有顶层排序 NULL 位置的已知分歧
///   面，000 不消费）；
/// - 窗口子句内嵌套窗口调用。
pub(crate) fn extract_window_call(expr: &Expr) -> Result<WindowCall, PlanError> {
    let Expr::Function(f) = expr else {
        // 结构性不可达（is_window_function_call 门控）。
        return Err(PlanError::UnsupportedExpression("WINDOW".into()));
    };
    let name = f.name.to_string().to_uppercase();
    let kind = match name.as_str() {
        "ROW_NUMBER" => WindowFuncKind::RowNumber,
        "RANK" => WindowFuncKind::Rank,
        "DENSE_RANK" => WindowFuncKind::DenseRank,
        _ => return Err(PlanError::UnsupportedExpression(name)),
    };
    if !f.args.is_empty() {
        return Err(PlanError::ParseError(format!(
            "window function '{name}' takes no arguments"
        )));
    }
    let Some(sqlparser::ast::WindowType::WindowSpec(spec)) = f.over.as_ref() else {
        return Err(PlanError::ParseError(format!(
            "named window references are not supported; use OVER (…) (function '{name}')"
        )));
    };
    if spec.window_frame.is_some() {
        return Err(PlanError::ParseError(format!(
            "a frame clause is not supported for the window function '{name}'; frames apply to aggregate window functions"
        )));
    }
    for part in spec
        .partition_by
        .iter()
        .chain(spec.order_by.iter().map(|ob| &ob.expr))
    {
        if contains_window_call(part) {
            return Err(PlanError::ParseError(format!(
                "window function calls cannot be nested inside the window clause of '{name}'"
            )));
        }
    }
    for ob in &spec.order_by {
        if ob.nulls_first.is_some() {
            return Err(PlanError::ParseError(format!(
                "NULLS FIRST/LAST is not supported in the window ORDER BY of '{name}'"
            )));
        }
    }
    Ok(WindowCall {
        kind,
        source: expr.clone(),
        partition_exprs: spec.partition_by.clone(),
        order_keys: spec
            .order_by
            .iter()
            .map(|ob| (ob.expr.clone(), ob.asc.unwrap_or(true)))
            .collect(),
    })
}

/// 提取-注册遍历（表达式项嵌窗面）：自顶向下遇窗口调用即注册进共享清单
///（按 `source` 去重——同一调用共享一个扩展列），不进入已注册调用的窗口
/// 子句（嵌套形态已在 `extract_window_call` 点名拒绝）。
pub(crate) fn register_window_calls(
    expr: &Expr,
    calls: &mut Vec<WindowCall>,
) -> Result<(), PlanError> {
    match expr {
        Expr::Function(f) => {
            if is_window_function_call(expr) {
                let call = extract_window_call(expr)?;
                if !calls.iter().any(|c| c.source == call.source) {
                    calls.push(call);
                }
                return Ok(());
            }
            for arg in &f.args {
                if let sqlparser::ast::FunctionArg::Unnamed(
                    sqlparser::ast::FunctionArgExpr::Expr(e),
                ) = arg
                {
                    register_window_calls(e, calls)?;
                }
            }
            Ok(())
        }
        Expr::BinaryOp { left, right, .. } => {
            register_window_calls(left, calls)?;
            register_window_calls(right, calls)
        }
        Expr::UnaryOp { expr: inner, .. } => register_window_calls(inner, calls),
        Expr::Nested(inner) => register_window_calls(inner, calls),
        Expr::Cast { expr: inner, .. } => register_window_calls(inner, calls),
        Expr::Case {
            operand,
            conditions,
            results,
            else_result,
        } => {
            if let Some(op) = operand {
                register_window_calls(op, calls)?;
            }
            for e in conditions.iter().chain(results.iter()) {
                register_window_calls(e, calls)?;
            }
            if let Some(e) = else_result {
                register_window_calls(e, calls)?;
            }
            Ok(())
        }
        Expr::Trim {
            expr: inner,
            trim_what,
            ..
        } => {
            register_window_calls(inner, calls)?;
            if let Some(e) = trim_what {
                register_window_calls(e, calls)?;
            }
            Ok(())
        }
        Expr::Ceil { expr: inner, .. } | Expr::Floor { expr: inner, .. } => {
            register_window_calls(inner, calls)
        }
        _ => Ok(()),
    }
}

impl PlanBuilder {
    /// 窗口输出行上的表达式编译器（MS64 Iteration 000，T3）。
    ///
    /// 行形状 = `[input_columns..., window_results...]`：`input_columns` 是
    /// 窗口输入形状列名（基段），`window_calls` 与 `base_width` 描述扩展段
    ///（注册序号 → `base_width + reg_idx` 列）。臂集合 = 既有聚合输出行
    /// 编译器（`compile_aggregate_row_expr`）的现有臂；差异只在引用解析与
    /// 拒绝通道：
    /// - 标识符在输入形状解析，查无 → `ColumnNotFound`（无分组键绑定语义）；
    /// - 窗口调用引用 → 按源表达式回查注册序号的扩展列引用；
    /// - 聚合调用点名拒绝（混排在分类期已拒，本臂为窗口行编译的防御面）。
    pub(crate) fn compile_window_row_expr(
        &self,
        expr: &Expr,
        input_columns: &[String],
        window_calls: &[WindowCall],
        base_width: usize,
    ) -> Result<ExpressionRef, PlanError> {
        match expr {
            Expr::Identifier(ident) => {
                if ident.value.to_uppercase() == "NULL" {
                    return Ok(Arc::new(ConstantExpression { value: Value::Null }));
                }
                let column_name = ident.value.to_lowercase();
                match input_columns
                    .iter()
                    .position(|c| c.to_lowercase() == column_name)
                {
                    Some(column_index) => Ok(Arc::new(ColumnExpression {
                        column_name,
                        column_index,
                    })),
                    None => Err(PlanError::ColumnNotFound(column_name)),
                }
            }
            Expr::Function(f) => {
                if is_aggregate_expr(expr) {
                    return Err(PlanError::ParseError(
                        "aggregate functions cannot be nested inside a window function query"
                            .to_string(),
                    ));
                }
                if is_window_function_call(expr) {
                    let name = f.name.to_string().to_uppercase();
                    let reg_idx = window_calls
                        .iter()
                        .position(|c| c.source == *expr)
                        .ok_or_else(|| {
                            PlanError::ParseError(format!(
                                "window function '{name}' is not registered in this query"
                            ))
                        })?;
                    let kind = window_calls[reg_idx].kind;
                    return Ok(Arc::new(ColumnExpression {
                        column_name: kind.name().to_string(),
                        column_index: base_width + reg_idx,
                    }));
                }
                let func_name = f.name.to_string().to_uppercase();
                if func_name == "COALESCE" {
                    let mut args = Vec::with_capacity(f.args.len());
                    for arg in &f.args {
                        match arg {
                            sqlparser::ast::FunctionArg::Unnamed(
                                sqlparser::ast::FunctionArgExpr::Expr(e),
                            ) => {
                                args.push(self.compile_window_row_expr(
                                    e,
                                    input_columns,
                                    window_calls,
                                    base_width,
                                )?);
                            }
                            _ => {
                                return Err(PlanError::UnsupportedExpression(
                                    "COALESCE ARGUMENT".into(),
                                ))
                            }
                        }
                    }
                    if args.is_empty() {
                        return Err(PlanError::ParseError(
                            "COALESCE requires at least one argument".to_string(),
                        ));
                    }
                    Ok(Arc::new(CoalesceExpression { args }))
                } else if is_scalar_function(&func_name) {
                    // 既有标量 OVER/量化词拒绝通道逐字节保持（含函数名点名）。
                    if f.over.is_some() {
                        return Err(PlanError::ParseError(format!(
                            "OVER (window function) is not supported for scalar function '{}'",
                            func_name
                        )));
                    }
                    if f.distinct {
                        return Err(PlanError::ParseError(format!(
                            "DISTINCT is not supported for scalar function '{}'",
                            func_name
                        )));
                    }
                    if f.filter.is_some() {
                        return Err(PlanError::ParseError(format!(
                            "FILTER clause is not supported for scalar function '{}'",
                            func_name
                        )));
                    }
                    if f.null_treatment.is_some() {
                        return Err(PlanError::ParseError(format!(
                            "NULL treatment (IGNORE/RESPECT NULLS) is not supported for scalar function '{}'",
                            func_name
                        )));
                    }
                    if !f.order_by.is_empty() {
                        return Err(PlanError::ParseError(format!(
                            "ORDER BY is not supported for scalar function '{}'",
                            func_name
                        )));
                    }
                    let mut args = Vec::with_capacity(f.args.len());
                    for arg in &f.args {
                        match arg {
                            sqlparser::ast::FunctionArg::Unnamed(
                                sqlparser::ast::FunctionArgExpr::Expr(e),
                            ) => {
                                args.push(self.compile_window_row_expr(
                                    e,
                                    input_columns,
                                    window_calls,
                                    base_width,
                                )?);
                            }
                            sqlparser::ast::FunctionArg::Unnamed(_) => {
                                return Err(PlanError::ParseError(format!(
                                    "'*' wildcard argument is not supported for scalar function '{}'",
                                    func_name
                                )));
                            }
                            sqlparser::ast::FunctionArg::Named { .. } => {
                                return Err(PlanError::ParseError(format!(
                                    "Named arguments are not supported for scalar function '{}'",
                                    func_name
                                )));
                            }
                        }
                    }
                    check_scalar_function(&func_name, args.len()).map_err(PlanError::ParseError)?;
                    Ok(Arc::new(FunctionExpression {
                        name: func_name,
                        args,
                    }))
                } else {
                    Err(PlanError::UnsupportedExpression(func_name))
                }
            }
            Expr::Value(v) => {
                let value = value_from_sqlparser(v)?;
                Ok(Arc::new(ConstantExpression { value }))
            }
            // `DATE '...'` / `TIMESTAMP '...'` 类型字面量（与聚合输出行编译器
            // 同语义：plan 期解析，解析失败点名）。
            Expr::TypedString { data_type, value } => {
                use sqlparser::ast::{DataType, TimezoneInfo};
                let parsed = match data_type {
                    DataType::Date => crate::executor::datetime::parse_date(value).map(Value::Date),
                    DataType::Datetime(_) | DataType::Timestamp(_, TimezoneInfo::None) => {
                        crate::executor::datetime::parse_timestamp(value).map(Value::Timestamp)
                    }
                    _ => None,
                };
                match parsed {
                    Some(v) => Ok(Arc::new(ConstantExpression { value: v })),
                    None => match data_type {
                        DataType::Date
                        | DataType::Datetime(_)
                        | DataType::Timestamp(_, TimezoneInfo::None) => Err(PlanError::ParseError(
                            format!("invalid DATE/TIMESTAMP literal: '{value}'"),
                        )),
                        _ => Err(PlanError::UnsupportedExpression(
                            data_type.to_string().to_uppercase(),
                        )),
                    },
                }
            }
            // 负数字面量 -42（与 build_expression 同语义）。
            Expr::UnaryOp {
                op: sqlparser::ast::UnaryOperator::Minus,
                expr: inner,
            } => {
                if let Expr::Value(v) = inner.as_ref() {
                    let value = value_from_sqlparser(v)?;
                    match value {
                        Value::Int(n) => Ok(Arc::new(ConstantExpression {
                            value: Value::Int(-n),
                        })),
                        Value::Float(f) => Ok(Arc::new(ConstantExpression {
                            value: Value::Float(-f),
                        })),
                        _ => Err(PlanError::UnsupportedValue),
                    }
                } else {
                    Err(PlanError::UnsupportedValue)
                }
            }
            // 算术项（AND/OR 与比较操作符沿既有拒绝通道）。
            Expr::BinaryOp { left, op, right } => {
                use sqlparser::ast::BinaryOperator as SqlOp;
                let arith_op = match op {
                    SqlOp::Plus => ArithOp::Add,
                    SqlOp::Minus => ArithOp::Sub,
                    SqlOp::Multiply => ArithOp::Mul,
                    SqlOp::Divide => ArithOp::Div,
                    _ => {
                        return Err(PlanError::UnsupportedExpression(format!(
                            "ARITHMETIC OPERATOR {op}"
                        )))
                    }
                };
                Ok(Arc::new(BinaryArithExpression {
                    left: self.compile_window_row_expr(
                        left,
                        input_columns,
                        window_calls,
                        base_width,
                    )?,
                    op: arith_op,
                    right: self.compile_window_row_expr(
                        right,
                        input_columns,
                        window_calls,
                        base_width,
                    )?,
                }))
            }
            Expr::Nested(inner) => {
                self.compile_window_row_expr(inner, input_columns, window_calls, base_width)
            }
            // CAST — strict target mapping；FORMAT 子句与未知类型点名拒绝。
            Expr::Cast {
                expr: inner,
                data_type,
                format,
            } => {
                if format.is_some() {
                    return Err(PlanError::ParseError(
                        "CAST ... FORMAT clause is not supported".to_string(),
                    ));
                }
                let target = self.convert_cast_data_type(data_type)?;
                Ok(Arc::new(CastExpression {
                    expr: self.compile_window_row_expr(
                        inner,
                        input_columns,
                        window_calls,
                        base_width,
                    )?,
                    target,
                }))
            }
            Expr::TryCast { .. } => Err(PlanError::ParseError(
                "TRY_CAST is not supported".to_string(),
            )),
            // CASE — searched form；分支条件沿聚合输出行编译器的 build_having
            // 通道（谓词在窗口输出行上求值，行形状同基段解析）。
            Expr::Case {
                operand,
                conditions,
                results,
                else_result,
            } => {
                let mut whens = Vec::with_capacity(conditions.len());
                for (cond, result) in conditions.iter().zip(results.iter()) {
                    let cond_expr = match operand {
                        Some(op) => Expr::BinaryOp {
                            left: op.clone(),
                            op: sqlparser::ast::BinaryOperator::Eq,
                            right: Box::new(cond.clone()),
                        },
                        None => cond.clone(),
                    };
                    let cond_pred = self.build_having(&cond_expr, input_columns, &[])?;
                    let result_expr = self.compile_window_row_expr(
                        result,
                        input_columns,
                        window_calls,
                        base_width,
                    )?;
                    whens.push((cond_pred, result_expr));
                }
                let else_ = match else_result {
                    Some(e) => Some(self.compile_window_row_expr(
                        e,
                        input_columns,
                        window_calls,
                        base_width,
                    )?),
                    None => None,
                };
                Ok(Arc::new(CaseExpression { whens, else_ }))
            }
            // TRIM — plain form only（既有拒绝文案逐字节保持）。
            Expr::Trim {
                expr: inner,
                trim_where,
                trim_what,
                trim_characters,
            } => {
                if trim_where.is_some()
                    || trim_what.is_some()
                    || trim_characters
                        .as_ref()
                        .is_some_and(|chars| !chars.is_empty())
                {
                    return Err(PlanError::ParseError(
                        "TRIM with a trim specification (BOTH/LEADING/TRAILING or custom characters) is not supported; only trim(s) is supported"
                            .to_string(),
                    ));
                }
                Ok(Arc::new(FunctionExpression {
                    name: "TRIM".to_string(),
                    args: vec![self.compile_window_row_expr(
                        inner,
                        input_columns,
                        window_calls,
                        base_width,
                    )?],
                }))
            }
            // CEIL/FLOOR — plain form only。
            Expr::Ceil { expr: inner, field } => self.compile_window_ceil_floor(
                "CEIL",
                inner,
                field,
                input_columns,
                window_calls,
                base_width,
            ),
            Expr::Floor { expr: inner, field } => self.compile_window_ceil_floor(
                "FLOOR",
                inner,
                field,
                input_columns,
                window_calls,
                base_width,
            ),
            _ => Err(PlanError::UnsupportedExpression("EXPRESSION".into())),
        }
    }

    /// CEIL/FLOOR 纯形态共享体（`TO DateTimeField` 规格化形态点名拒绝）。
    fn compile_window_ceil_floor(
        &self,
        name: &str,
        expr: &Expr,
        field: &sqlparser::ast::DateTimeField,
        input_columns: &[String],
        window_calls: &[WindowCall],
        base_width: usize,
    ) -> Result<ExpressionRef, PlanError> {
        if !matches!(field, sqlparser::ast::DateTimeField::NoDateTime) {
            return Err(PlanError::ParseError(format!(
                "{name} with a TO date-time field is not supported; only {name}(x) is supported"
            )));
        }
        Ok(Arc::new(FunctionExpression {
            name: name.to_string(),
            args: vec![self.compile_window_row_expr(
                expr,
                input_columns,
                window_calls,
                base_width,
            )?],
        }))
    }
}
