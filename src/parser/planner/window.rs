//! PlanBuilder — 窗口函数调用检测、提取与窗口输出行表达式编译
//! （MS64 Iteration 000：排名函数 ROW_NUMBER / RANK / DENSE_RANK；
//! 001：聚合名 COUNT/SUM/AVG/MIN/MAX/GROUP_CONCAT 默认帧与偏移名 LAG/LEAD；
//! 002：聚合名 ROWS 显式帧）。
//!
//! 窗口名单 = 排名三函数 ∪ 聚合六名 ∪ LAG/LEAD；名单外 OVER 调用不进入
//! 本模块（标量名 / 其余名沿既有通道逐字节不变）。范围外形态在
//! [`extract_window_call`] 计划期点名拒绝：命名窗口引用、聚合名的矩阵外
//! 帧形态与 DISTINCT/分隔符形态、排名/偏移名的任意帧子句、窗口 ORDER BY
//! NULLS 限定词、嵌套窗口调用、带参排名调用、非法 LAG-LEAD offset 与
//! 非法 ROWS 帧边界。

use super::aggregate::is_aggregate_expr;
use super::PlanBuilder;
use crate::executor::WindowFuncKind;
use crate::executor::{
    check_scalar_function, is_scalar_function, ArithOp, BinaryArithExpression, CaseExpression,
    CastExpression, CoalesceExpression, ColumnExpression, ConstantExpression, ExpressionRef,
    FunctionExpression, Value, WindowFrameBoundSpec, WindowFrameSpec,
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
/// `args` / `offset` / `default_expr` 为 001 增补的函数参数（聚合实参 /
/// LAG-LEAD value 与 offset/default），窗口分支在输入形状上编译。
#[derive(Debug, Clone)]
pub(crate) struct WindowCall {
    pub kind: WindowFuncKind,
    pub source: Expr,
    pub partition_exprs: Vec<Expr>,
    /// 排序键（表达式, asc；`asc` 缺省 = true）。
    pub order_keys: Vec<(Expr, bool)>,
    /// 聚合实参 / LAG-LEAD value 表达式（CountStar 空、其余恰 1）。
    pub args: Vec<Expr>,
    /// LAG/LEAD 偏移（非负整数字面量；缺省 1 由消费侧取）。
    pub offset: Option<u64>,
    /// LAG/LEAD default 表达式（缺省 NULL）。
    pub default_expr: Option<Expr>,
    /// 帧形态（MS64 Iteration 002 承载：Default = 无帧子句；RangeDefault =
    /// 显式 RANGE 默认帧；Rows = 显式 ROWS 帧——边界已过计划期静态校验）。
    pub frame: WindowFrameSpec,
}

/// 窗口名单判定（MS64 Iteration 001 名单）：`over` 存在且函数名 ∈
/// {ROW_NUMBER, RANK, DENSE_RANK}（000 排名）∪ {COUNT, SUM, AVG, MIN, MAX,
/// GROUP_CONCAT}（001 聚合名，默认帧语义）∪ {LAG, LEAD}（001 偏移名）。
/// 名单外 OVER 调用（标量名 / 清单外名）返回 false，落入既有通道。
pub(crate) fn is_window_function_call(expr: &Expr) -> bool {
    matches!(expr, Expr::Function(f) if f.over.is_some() && {
        matches!(
            f.name.to_string().to_uppercase().as_str(),
            "ROW_NUMBER" | "RANK" | "DENSE_RANK"
                | "COUNT" | "SUM" | "AVG" | "MIN" | "MAX" | "GROUP_CONCAT"
                | "LAG" | "LEAD"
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
/// 按函数类分派校验（MS64 Iteration 001 通道分派表）：
/// - 排名名（ROW_NUMBER/RANK/DENSE_RANK）：000 校验逐字节不变——无实参、
///   任意帧子句点名拒绝；
/// - 聚合名（COUNT/SUM/AVG/MIN/MAX/GROUP_CONCAT）：实参解析（COUNT(*) 与
///   单实参形态），帧形态接受「缺省」、显式
///   `RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW`（同语义默认帧）与
///   ROWS 显式帧全接受矩阵（含 `ROWS <start>` 简写；边界静态校验见
///   [`parse_rows_frame`]），其余帧形态（GROUPS 任意、带偏移 RANGE、
///   `UNBOUNDED FOLLOWING` 尾、RANGE 简写）点名拒绝；DISTINCT 量化词与
///   GROUP_CONCAT 分隔符形态点名拒绝；
/// - 偏移名（LAG/LEAD）：实参 1..=3（value[, offset[, default]]），offset
///   须非负整数字面量（缺省 1、0 = 当前行），帧子句沿既有排名帧文案拒绝。
///
/// 全类共通：`OVER <命名窗口>` 引用、窗口 ORDER BY `NULLS FIRST/LAST`、
/// 窗口子句与函数实参内嵌套窗口调用——计划期点名拒绝（ParseError → 42601）。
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
        "COUNT" => WindowFuncKind::Count,
        "SUM" => WindowFuncKind::Sum,
        "AVG" => WindowFuncKind::Avg,
        "MIN" => WindowFuncKind::Min,
        "MAX" => WindowFuncKind::Max,
        "GROUP_CONCAT" => WindowFuncKind::GroupConcat,
        "LAG" => WindowFuncKind::Lag,
        "LEAD" => WindowFuncKind::Lead,
        _ => return Err(PlanError::UnsupportedExpression(name)),
    };
    let Some(sqlparser::ast::WindowType::WindowSpec(spec)) = f.over.as_ref() else {
        return Err(PlanError::ParseError(format!(
            "named window references are not supported; use OVER (…) (function '{name}')"
        )));
    };

    // 函数类实参解析（排名无实参的既有文案逐字节保持）。
    let mut args: Vec<Expr> = Vec::new();
    let mut offset: Option<u64> = None;
    let mut default_expr: Option<Expr> = None;
    let mut kind_is_count_star = false;
    let ranking = matches!(
        kind,
        WindowFuncKind::RowNumber | WindowFuncKind::Rank | WindowFuncKind::DenseRank
    );
    if ranking {
        if !f.args.is_empty() {
            return Err(PlanError::ParseError(format!(
                "window function '{name}' takes no arguments"
            )));
        }
    } else if matches!(kind, WindowFuncKind::Lag | WindowFuncKind::Lead) {
        // LAG/LEAD(expr[, offset[, default]])。
        if f.args.is_empty() || f.args.len() > 3 {
            return Err(PlanError::ParseError(format!(
                "window function '{name}' takes 1 to 3 arguments"
            )));
        }
        for (i, arg) in f.args.iter().enumerate() {
            let sqlparser::ast::FunctionArg::Unnamed(sqlparser::ast::FunctionArgExpr::Expr(e)) =
                arg
            else {
                return Err(PlanError::ParseError(format!(
                    "window function '{name}' takes plain expression arguments"
                )));
            };
            match i {
                0 => args.push(e.clone()),
                1 => {
                    offset = Some(parse_window_offset(name.as_str(), e)?);
                }
                _ => default_expr = Some(e.clone()),
            }
        }
    } else {
        // 聚合名：DISTINCT 量化词点名拒绝（窗口面只支持非 DISTINCT 形态）。
        if f.distinct {
            return Err(PlanError::ParseError(format!(
                "DISTINCT is not supported for aggregate window function '{name}'"
            )));
        }
        // GROUP_CONCAT 分隔符形态（R2 清单为单参形态）不在窗口需求面——
        // 诚实点名拒绝优于静默丢弃分隔符。
        if kind == WindowFuncKind::GroupConcat && f.args.len() > 1 {
            return Err(PlanError::ParseError(
                "GROUP_CONCAT with a separator argument is not supported as a window function"
                    .to_string(),
            ));
        }
        if f.args.len() != 1 {
            return Err(PlanError::ParseError(format!(
                "aggregate window function '{name}' takes exactly one argument"
            )));
        }
        let sqlparser::ast::FunctionArg::Unnamed(arg_expr) = &f.args[0] else {
            return Err(PlanError::ParseError(format!(
                "aggregate window function '{name}' takes exactly one argument"
            )));
        };
        match arg_expr {
            sqlparser::ast::FunctionArgExpr::Wildcard => {
                if kind != WindowFuncKind::Count {
                    return Err(PlanError::ParseError(format!(
                        "aggregate window function '{name}' takes exactly one argument"
                    )));
                }
                kind_is_count_star = true;
            }
            sqlparser::ast::FunctionArgExpr::Expr(e) => args.push(e.clone()),
            sqlparser::ast::FunctionArgExpr::QualifiedWildcard(_) => {
                return Err(PlanError::ParseError(format!(
                    "aggregate window function '{name}' takes exactly one argument"
                )));
            }
        }
    }

    // 聚合名帧形态分派（MS64 Iteration 002）：接受「无帧」、显式
    // `RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW`（SQL 默认帧，与
    // 无帧同语义）与 ROWS 显式帧全接受矩阵（含 `ROWS <start>` 简写）；其余
    // 形态（GROUPS 任意、带偏移 RANGE、`UNBOUNDED FOLLOWING` 尾、RANGE
    // 简写）点名拒绝（单位文案语义收窄为真实支持面）。排名/偏移名沿既有
    // 排名帧文案逐字节。
    let mut frame = WindowFrameSpec::Default;
    if let Some(window_frame) = spec.window_frame.as_ref() {
        if ranking || matches!(kind, WindowFuncKind::Lag | WindowFuncKind::Lead) {
            return Err(PlanError::ParseError(format!(
                "a frame clause is not supported for the window function '{name}'; frames apply to aggregate window functions"
            )));
        }
        let default_frame_form = matches!(
            window_frame,
            sqlparser::ast::WindowFrame {
                units: sqlparser::ast::WindowFrameUnits::Range,
                start_bound: sqlparser::ast::WindowFrameBound::Preceding(None),
                end_bound: Some(sqlparser::ast::WindowFrameBound::CurrentRow),
            }
        );
        if default_frame_form {
            frame = WindowFrameSpec::RangeDefault;
        } else if matches!(window_frame.units, sqlparser::ast::WindowFrameUnits::Rows) {
            frame = parse_rows_frame(name.as_str(), window_frame)?;
        } else {
            return Err(PlanError::ParseError(format!(
                "frame clause {} is not supported for the window function '{name}'; only the default frame, RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW, or ROWS frame bounds is supported",
                window_frame.units
            )));
        }
    }

    // 嵌套窗口调用：窗口子句表达式与函数实参（聚合实参 / LAG-LEAD
    // value/default）均下探点名拒绝。
    for part in spec
        .partition_by
        .iter()
        .chain(spec.order_by.iter().map(|ob| &ob.expr))
        .chain(args.iter())
        .chain(default_expr.iter())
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

    let kind = if kind_is_count_star {
        WindowFuncKind::CountStar
    } else {
        kind
    };
    Ok(WindowCall {
        kind,
        source: expr.clone(),
        partition_exprs: spec.partition_by.clone(),
        order_keys: spec
            .order_by
            .iter()
            .map(|ob| (ob.expr.clone(), ob.asc.unwrap_or(true)))
            .collect(),
        args,
        offset,
        default_expr,
        frame,
    })
}

/// LAG/LEAD offset 字面量解析：非负整数字面量合法（0 = 当前行）；负数
///（sqlparser 落 UnaryOp Minus，一并拒绝）、浮点、字符串、非字面量表达式
/// 点名拒绝（文案点名函数与 offset）。
fn parse_window_offset(name: &str, expr: &Expr) -> Result<u64, PlanError> {
    let reject = || {
        Err(PlanError::ParseError(format!(
            "window function '{name}' offset must be a non-negative integer literal"
        )))
    };
    match expr {
        Expr::Value(v) => match value_from_sqlparser(v) {
            Ok(Value::Int(n)) if n >= 0 => Ok(n as u64),
            _ => reject(),
        },
        _ => reject(),
    }
}

/// ROWS 帧边界 `<n>` 字面量解析（E10）：非负整数字面量合法（0 = 当前行）；
/// 负数（sqlparser 落 UnaryOp Minus）、浮点、字符串、非字面量表达式点名
/// 拒绝——与 [`parse_window_offset`] 同模式，文案点名函数与 frame bound。
fn parse_frame_bound_offset(name: &str, expr: &Expr) -> Result<u64, PlanError> {
    let reject = || {
        Err(PlanError::ParseError(format!(
            "window function '{name}' frame bound must be a non-negative integer literal"
        )))
    };
    match expr {
        Expr::Value(v) => match value_from_sqlparser(v) {
            Ok(Value::Int(n)) if n >= 0 => Ok(n as u64),
            _ => reject(),
        },
        _ => reject(),
    }
}

/// 单个 ROWS 帧边界 AST → 承载形态（CURRENT ROW / UNBOUNDED 两端 / `<n>`
/// 偏移，`<n>` 经 [`parse_frame_bound_offset`] 校验）。
fn parse_frame_bound(
    name: &str,
    bound: &sqlparser::ast::WindowFrameBound,
) -> Result<WindowFrameBoundSpec, PlanError> {
    match bound {
        sqlparser::ast::WindowFrameBound::CurrentRow => Ok(WindowFrameBoundSpec::CurrentRow),
        sqlparser::ast::WindowFrameBound::Preceding(None) => {
            Ok(WindowFrameBoundSpec::UnboundedPreceding)
        }
        sqlparser::ast::WindowFrameBound::Following(None) => {
            Ok(WindowFrameBoundSpec::UnboundedFollowing)
        }
        sqlparser::ast::WindowFrameBound::Preceding(Some(n)) => Ok(
            WindowFrameBoundSpec::Preceding(parse_frame_bound_offset(name, n)?),
        ),
        sqlparser::ast::WindowFrameBound::Following(Some(n)) => Ok(
            WindowFrameBoundSpec::Following(parse_frame_bound_offset(name, n)?),
        ),
    }
}

/// ROWS 帧解析与静态校验（E10，计划期）：`ROWS <start>` 简写 end 缺省
/// CURRENT ROW；结构非法形态（end UNBOUNDED PRECEDING、start UNBOUNDED
/// FOLLOWING）与越序边界点名拒绝——边界序 UNBOUNDED PRECEDING < `<n>`
/// PRECEDING < CURRENT ROW < `<n>` FOLLOWING < UNBOUNDED FOLLOWING，同
/// PRECEDING 类内 start ≤ end 当且仅当 n_start ≥ n_end，同 FOLLOWING 类内
/// 当且仅当 n_start ≤ n_end（符号偏移一次比较覆盖）。
fn parse_rows_frame(
    name: &str,
    frame: &sqlparser::ast::WindowFrame,
) -> Result<WindowFrameSpec, PlanError> {
    let start = parse_frame_bound(name, &frame.start_bound)?;
    let end = match &frame.end_bound {
        Some(bound) => parse_frame_bound(name, bound)?,
        // `ROWS <start>` 简写：标准缺省 end = CURRENT ROW。
        None => WindowFrameBoundSpec::CurrentRow,
    };
    let reject = || {
        Err(PlanError::ParseError(format!(
            "window function '{name}' frame bounds are invalid or misordered"
        )))
    };
    if matches!(end, WindowFrameBoundSpec::UnboundedPreceding)
        || matches!(start, WindowFrameBoundSpec::UnboundedFollowing)
    {
        return reject();
    }
    if start.relative_offset() > end.relative_offset() {
        return reject();
    }
    Ok(WindowFrameSpec::Rows { start, end })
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
                // MS64 Iteration 001：窗口判定先于聚合防御——名单含聚合名后，
                // 聚合名 OVER 调用是窗口调用（扩展列引用），非窗口的聚合
                // 调用维持既有防御文案逐字节。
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
                if is_aggregate_expr(expr) {
                    return Err(PlanError::ParseError(
                        "aggregate functions cannot be nested inside a window function query"
                            .to_string(),
                    ));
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
