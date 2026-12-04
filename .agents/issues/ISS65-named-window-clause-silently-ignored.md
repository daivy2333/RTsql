# WINDOW 命名窗口子句解析后被静默忽略（不报错不生效）

- Status: closed
- Filed: 2026-12-04
- Source: Plan 实现调查（change 2026-12-04-ms64-window-functions，分支 changes/2026-12-04-ms64-window-functions commit 54d6038 产物）
- Environment: Linux WSL2 x64；Rust（cargo dev profile 本地构建）；sqlparser 0.44.0（crates.io）；master d42a1a9

## 缺陷描述

sqlparser 解析 `WINDOW w AS (…)` 填充 `Select.named_window` 后，`src/parser/` 下仅 `src/parser/placeholder.rs:430` 的占位符遍历（`?` 参数替换）触达该字段，`src/parser/planner/query.rs::build_query` 不读取 `select.named_window`，全仓库无语义消费点；命名窗口定义被丢弃。

- 预期：本产品暂不支持命名窗口语义，WINDOW 子句（及 `OVER <name>` 引用）应计划期点名拒绝，不静默忽略。
- 实际：含 WINDOW 子句的查询按普通 SELECT 静默执行，返回全部行，退出码 0，无任何错误或提示（`OVER <name>` 引用另落入既有 OVER 拒绝通道，与 WINDOW 子句本身无关）。
- 位置：`src/parser/planner/query.rs::build_query`（`select.named_window` 无读取）。

## 影响

- 当前：书写 WINDOW 子句的查询静默丢弃窗口定义。2026-12-04 master 复验：`SELECT id FROM t WINDOW w AS (ORDER BY id)`（t 4 行）exit 0 返回全部 4 行。
- 潜在：与 ISS64/ISS66 同属静默错误结果面——语法被接受而语义不生效，用户无从察觉定义被丢弃。

## 事件记录

None

## 处置

scheduled → change 2026-12-04-ms64-window-functions（Iteration 000 T5②：`select.named_window` 非空时计划期点名拒绝「WINDOW clause (named windows) is not supported」）。修复已在该 change 分支 commit 55f4b2a 实施，未合入 master；本条目在 change 收尾时改 fixed → change。

- 2026-12-04 closed，scheduled → fixed → change 2026-12-04-ms64-window-functions：change 四个 Iteration 均 accepted 并收尾合回 master（merge commit ccb7655，master 4d73b24）。修复面：Iteration 000 T5②，`build_query` 对 `select.named_window` 非空计划期点名拒绝「WINDOW clause (named windows) is not supported」（`src/parser/planner/query.rs:1534-1536`）；`OVER <命名窗口>` 引用另经拒绝矩阵点名（`tests/window_function_test.rs` 拒绝矩阵覆盖）。核验（2026-12-04 master 4d73b24）：grep 确认守卫与先行测试在场（`tests/window_function_test.rs::window_clause_is_named_rejected`）；实际运行 `cargo test --test window_function_test -- qualify_is_named_rejected window_clause_is_named_rejected top_level_order_by_nulls_qualifier_is_named_rejected --test-threads=1`，结果 `test result: ok. 3 passed; 0 failed`。

## 证据

- 调查正文（分支 changes/2026-12-04-ms64-window-functions commit 54d6038）：`.agents/changes/2026-12-04-ms64-window-functions/proposal.md`（R7、E3）、`iterations/000-initial/000-initial.md`（Investigation Facts「`Select.named_window`、`Query.qualify` 无消费（静默忽略）」、T5②）。
- 复验（2026-12-04，master d42a1a9 重新构建 debug 二进制）：
  - 消费点缺失：`grep -rn 'named_window' src/` 仅命中 `src/parser/placeholder.rs:430` 占位符遍历。
  - 行为复现：临时库 t(id) 4 行，`rtsql <db> "SELECT id FROM t WINDOW w AS (ORDER BY id)"` → exit 0，返回 `[3],[1],[2],[null]` 全部 4 行，无错误。
