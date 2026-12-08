//! FK MATCH 族声明的计划期点名扫描（MS67 / ISS82）。
//!
//! sqlparser 0.44 的 FK AST 无 MATCH 槽位（design D5/P4 实证）：`FOREIGN KEY
//! … REFERENCES … MATCH FULL|PARTIAL|SIMPLE` 在解析期以通用 Parse error 失败，
//! MATCH 身份在 AST 中不可承载，planner 的 FK 声明矩阵不可达。本模块只在
//! [`crate::parser::ast::parse_sql`] **解析失败后**运行 token 级判别（P5 模式，
//! design D5「先解析、失败后扫描」）：解析成功的语句永不扫描。

use sqlparser::dialect::GenericDialect;
use sqlparser::tokenizer::{Token, Tokenizer};

/// 扫描 SQL 文本中的 FK MATCH 族拼写（解析失败后的点名判别）。
///
/// 判别模式（P5 实证）：token 流跳过 `Whitespace` 后，`Word(REFERENCES)`
/// 之后任意距离出现 `Word(MATCH) + Word(FULL|PARTIAL|SIMPLE)` 相邻词对即
/// 命中；按 `Word.value` 的大小写不敏感比较判定，不依赖 keyword 枚举。
/// FK 声明的五种拼法（表级、列级内联、`ON DELETE`/`ON UPDATE` 前置组合）
/// 全部命中；非 FK 上下文（如 `WHERE body MATCH 'x'`）、字符串字面量中的
/// "MATCH FULL"、`REFERENCES` 后无 MATCH 的声明不命中。
///
/// 命中返回对应能力名 static（`fk_resolve_action` / `fk_reject_characteristics`
/// 同通道的 `UnsupportedConstraint` 载荷）；未命中（含 tokenizer 自身失败）
/// 返回 `None`，调用方透出原通用 Parse error。
pub(crate) fn foreign_key_match_spelling(sql: &str) -> Option<&'static str> {
    let tokens = Tokenizer::new(&GenericDialect {}, sql).tokenize().ok()?;
    let mut saw_references = false;
    let mut saw_match = false;
    for token in tokens {
        match token {
            Token::Whitespace(_) => {}
            Token::Word(word) => {
                let value = word.value.as_str();
                if value.eq_ignore_ascii_case("REFERENCES") {
                    saw_references = true;
                    saw_match = false;
                } else if saw_references && value.eq_ignore_ascii_case("MATCH") {
                    saw_match = true;
                } else if saw_match {
                    saw_match = false;
                    if value.eq_ignore_ascii_case("FULL") {
                        return Some("FOREIGN KEY MATCH FULL");
                    } else if value.eq_ignore_ascii_case("PARTIAL") {
                        return Some("FOREIGN KEY MATCH PARTIAL");
                    } else if value.eq_ignore_ascii_case("SIMPLE") {
                        return Some("FOREIGN KEY MATCH SIMPLE");
                    }
                }
            }
            // 非词法 token（括号、逗号、字符串字面量等）打断 MATCH 相邻性，
            // 不打断 REFERENCES 之后的判别窗口。
            _ => saw_match = false,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 判别矩阵命中半面：FK 声明五种拼法命中并返回对应能力名 static；
    /// 小写拼写按同一判别命中（value 大小写不敏感比较）。
    #[test]
    fn fk_spellings_hit_named_capability() {
        // 表级。
        assert_eq!(
            foreign_key_match_spelling(
                "CREATE TABLE c (id INT PRIMARY KEY, pid INT, \
                 FOREIGN KEY (pid) REFERENCES p (id) MATCH FULL)"
            ),
            Some("FOREIGN KEY MATCH FULL")
        );
        // 列级内联。
        assert_eq!(
            foreign_key_match_spelling("CREATE TABLE c (pid INT REFERENCES p (id) MATCH FULL)"),
            Some("FOREIGN KEY MATCH FULL")
        );
        // `ON DELETE CASCADE` 前置组合。
        assert_eq!(
            foreign_key_match_spelling(
                "CREATE TABLE c (id INT PRIMARY KEY, pid INT, \
                 FOREIGN KEY (pid) REFERENCES p (id) ON DELETE CASCADE MATCH FULL)"
            ),
            Some("FOREIGN KEY MATCH FULL")
        );
        // PARTIAL / SIMPLE（表级）。
        assert_eq!(
            foreign_key_match_spelling(
                "CREATE TABLE c (id INT PRIMARY KEY, pid INT, \
                 FOREIGN KEY (pid) REFERENCES p (id) MATCH PARTIAL)"
            ),
            Some("FOREIGN KEY MATCH PARTIAL")
        );
        assert_eq!(
            foreign_key_match_spelling(
                "CREATE TABLE c (id INT PRIMARY KEY, pid INT, \
                 FOREIGN KEY (pid) REFERENCES p (id) MATCH SIMPLE)"
            ),
            Some("FOREIGN KEY MATCH SIMPLE")
        );
        // 小写拼写同一判别（value 大写比较语义）。
        assert_eq!(
            foreign_key_match_spelling("create table c (pid int references p (id) match full)"),
            Some("FOREIGN KEY MATCH FULL")
        );
    }

    /// 判别矩阵不命中半面：非 FK 上下文 MATCH、字符串字面量含 "MATCH FULL"、
    /// `REFERENCES` 后无 MATCH 的声明、无 `REFERENCES` 的 MATCH FULL 词对
    /// ——全部 `None`。
    #[test]
    fn non_fk_contexts_do_not_hit() {
        // FTS 式谓词（`MATCH` 后跟字符串字面量，非 FULL/PARTIAL/SIMPLE 词）。
        assert_eq!(
            foreign_key_match_spelling("SELECT * FROM t WHERE body MATCH 'full text'"),
            None
        );
        // 字符串字面量内含 "MATCH FULL" 词对。
        assert_eq!(
            foreign_key_match_spelling("INSERT INTO t VALUES ('REFERENCES x MATCH FULL', 1)"),
            None
        );
        // `REFERENCES` 后无 MATCH 的 FK 声明。
        assert_eq!(
            foreign_key_match_spelling(
                "CREATE TABLE c (id INT PRIMARY KEY, pid INT, \
                 FOREIGN KEY (pid) REFERENCES p (id) ON DELETE CASCADE)"
            ),
            None
        );
        // 无 `REFERENCES` 的 MATCH FULL 词对。
        assert_eq!(foreign_key_match_spelling("SELECT MATCH, FULL"), None);
    }
}
