//! MS65 Iter002（T9/R10/D11）：RENAME TO 的存储文本定点改写共享单元。
//!
//! 视图 `view_sql` 与 CHECK `expr` 的旧名引用改写走**重解析 → AST 定向替换
//! → `Display` 重渲染**的固定点（design D11）：只有确有旧名引用命中的文本才
//! 重渲染回写；不引用旧名的文本返回 `None`（字节面零改动，S20/S21 不触碰面）。
//! token 级子串替换禁止（A9 撞名误伤）——替换只发生在 AST 节点上：
//!
//! - 视图 SQL：`TableFactor::Table` 的单段 `ObjectName` == 旧名（FROM/JOIN/
//!   子查询/CTE 引用全部经 TableFactor 出现；函数名与列名不经过该节点，不误伤）。
//! - CHECK 表达式：`Expr::CompoundIdentifier` **第一段** == 旧名（限定引用；
//!   裸列标识符不是表引用，不触碰）。
//!
//! AST 遍历用 sqlparser 0.44 原生 `visitor` 特性（`VisitorMut` 可变访问器
//! ——覆盖 `Query`/`Expr` 全部引用形态，无手写遍历的形态缺口）。
//!
//! 损坏文本（重解析失败）按 `Err` 诚实化点名返回——SQL 层写者面不可达
//! （视图 sql 是 `Query::to_string()` 规范化形态、CHECK expr 是声明期
//! `Expr::to_string()` 原文，两者都是 parse→Display 不动点），仅防御。

use crate::parser::ast::parse_sql;
use std::convert::Infallible;

/// 视图 SQL 的表引用名改写（D11 固定点）。返回 `Ok(Some(新文本))` = 有旧名
/// 引用命中并已重渲染；`Ok(None)` = 不引用旧名（调用方零字节回写）；`Err(原因)`
/// = 重解析失败（损坏文本，调用方按 CheckConstraintBroken 同族诚实化点名）。
pub(crate) fn rewrite_view_table_refs(
    sql: &str,
    old: &str,
    new: &str,
) -> Result<Option<String>, String> {
    let stmts = parse_sql(sql).map_err(|e| format!("view definition re-parse failed: {e}"))?;
    if stmts.len() != 1 {
        return Err(format!(
            "view definition re-parse produced {} statements (expected 1)",
            stmts.len()
        ));
    }
    let mut stmt = stmts.into_iter().next().expect("len checked above");
    let mut visitor = TableRefRewriter {
        old,
        new,
        changed: false,
    };
    use sqlparser::ast::VisitMut;
    stmt.visit(&mut visitor);
    if !visitor.changed {
        return Ok(None);
    }
    Ok(Some(stmt.to_string()))
}

/// CHECK 表达式的限定引用改写（D11 固定点）：复合标识符第一段 == 旧名 → 新名。
/// 表达式经 `SELECT <expr>` 包装重解析（`parse_sql` 只收语句），改写后取回内层
/// 表达式 `Display` 重渲染。返回形态同 [`rewrite_view_table_refs`]。
pub(crate) fn rewrite_check_qualifier(
    expr: &str,
    old: &str,
    new: &str,
) -> Result<Option<String>, String> {
    let wrapped = format!("SELECT {expr}");
    let stmts = parse_sql(&wrapped).map_err(|e| format!("check expression re-parse failed: {e}"))?;
    if stmts.len() != 1 {
        return Err(format!(
            "check expression re-parse produced {} statements (expected 1)",
            stmts.len()
        ));
    }
    let mut stmt = stmts.into_iter().next().expect("len checked above");
    let mut visitor = CheckQualifierRewriter {
        old,
        new,
        changed: false,
    };
    use sqlparser::ast::VisitMut;
    stmt.visit(&mut visitor);
    if !visitor.changed {
        return Ok(None);
    }
    // 取回内层表达式：SELECT 项第一项的 UnnamedExpr（包装形态自产自销，
    // 非该形态 = 内部不变量破坏，诚实报错不静默）。
    let rewritten = match &stmt {
        sqlparser::ast::Statement::Query(query) => match query.body.as_ref() {
            sqlparser::ast::SetExpr::Select(select) => match select.projection.first() {
                Some(sqlparser::ast::SelectItem::UnnamedExpr(e)) => e.to_string(),
                other => {
                    return Err(format!(
                        "check expression rewrite produced unexpected projection item: {other:?}"
                    ))
                }
            },
            other => {
                return Err(format!(
                    "check expression rewrite produced unexpected query body: {other:?}"
                ))
            }
        },
        other => {
            return Err(format!(
                "check expression rewrite produced unexpected statement: {other:?}"
            ))
        }
    };
    Ok(Some(rewritten))
}

/// 视图 SQL 表引用改写访问器：`TableFactor::Table` 单段名 == 旧名 → 新名。
struct TableRefRewriter<'a> {
    old: &'a str,
    new: &'a str,
    changed: bool,
}

impl sqlparser::ast::VisitorMut for TableRefRewriter<'_> {
    type Break = Infallible;

    fn pre_visit_table_factor(
        &mut self,
        table_factor: &mut sqlparser::ast::TableFactor,
    ) -> std::ops::ControlFlow<Self::Break> {
        if let sqlparser::ast::TableFactor::Table { name, .. } = table_factor {
            if name.0.len() == 1 && name.0[0].value.to_lowercase() == self.old {
                name.0[0].value = self.new.to_string();
                self.changed = true;
            }
        }
        std::ops::ControlFlow::Continue(())
    }
}

/// CHECK 表达式限定引用改写访问器：复合标识符第一段 == 旧名 → 新名。
struct CheckQualifierRewriter<'a> {
    old: &'a str,
    new: &'a str,
    changed: bool,
}

impl sqlparser::ast::VisitorMut for CheckQualifierRewriter<'_> {
    type Break = Infallible;

    fn pre_visit_expr(
        &mut self,
        expr: &mut sqlparser::ast::Expr,
    ) -> std::ops::ControlFlow<Self::Break> {
        if let sqlparser::ast::Expr::CompoundIdentifier(parts) = expr {
            if !parts.is_empty() && parts[0].value.to_lowercase() == self.old {
                parts[0].value = self.new.to_string();
                self.changed = true;
            }
        }
        std::ops::ControlFlow::Continue(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn view_refs_rewrite_hits_only_old_name() {
        let sql = "SELECT a, b FROM t WHERE a IN (SELECT id FROM t2x) ORDER BY a LIMIT 3";
        let rewritten = rewrite_view_table_refs(sql, "t", "t2").unwrap().unwrap();
        assert!(rewritten.contains("FROM t2 WHERE"), "{rewritten:?}");
        // 更长名 t2x 不是旧名的精确匹配——保持原样（无前缀命中误伤）。
        assert!(rewritten.contains("FROM t2x"), "{rewritten:?}");
    }

    #[test]
    fn view_refs_no_hit_returns_none() {
        let sql = "SELECT id FROM other WHERE v = 't and t2'";
        assert!(rewrite_view_table_refs(sql, "t", "t2").unwrap().is_none());
    }

    #[test]
    fn check_qualifier_rewrite_first_segment_only() {
        let rewritten = rewrite_check_qualifier("t.v > 0 AND id >= 0", "t", "t2")
            .unwrap()
            .unwrap();
        assert!(rewritten.contains("t2.v"), "{rewritten:?}");
        // 二段列名的末段是列名——同名列名等于旧名不触碰。
        let rewritten = rewrite_check_qualifier("t.t > 0", "t", "t2").unwrap().unwrap();
        assert!(rewritten.contains("t2.t"), "{rewritten:?}");
    }

    #[test]
    fn check_qualifier_no_hit_returns_none() {
        assert!(rewrite_check_qualifier("id >= 0", "t", "t2").unwrap().is_none());
    }
}
