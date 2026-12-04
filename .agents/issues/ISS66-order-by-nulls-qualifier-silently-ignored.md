# 顶层 ORDER BY NULLS FIRST/LAST 限定词解析后被静默忽略

- Status: closed
- Filed: 2026-12-04
- Source: Plan 实现调查（change 2026-12-04-ms64-window-functions，分支 changes/2026-12-04-ms64-window-functions commit 54d6038 产物）
- Environment: Linux WSL2 x64；Rust（cargo dev profile 本地构建）；sqlparser 0.44.0（crates.io）；master d42a1a9

## 缺陷描述

sqlparser 解析 `ORDER BY … NULLS FIRST/LAST` 填充 `sqlparser::ast::OrderByExpr.nulls_first`（ast/query.rs:1153）后，全仓库对该字段零引用：顶层 ORDER BY 键装配 `src/parser/planner/query.rs:2875` 只读 `o.expr` 与 `o.asc`（`OrderByColumn { column, asc: o.asc.unwrap_or(true), expr }`），`nulls_first` 被丢弃，排序按默认 NULL 位置产出。

- 预期：`NULLS FIRST/LAST` 按 NULL 限定位置排序生效，或（本产品暂不支持该语义时）计划期点名拒绝；不静默忽略——proposal R9 原文指认为与 ISS50 同类的静默丢弃缺陷面。
- 实际：限定词被接受但无效，排序结果与不带限定词完全相同，退出码 0，无任何错误或提示。
- 位置：`src/parser/planner/query.rs::build_query` ORDER BY 键装配（`query.rs:2875` 起的 `OrderByExpr` 映射）。

## 影响

- 当前：书写 NULLS FIRST/LAST 的查询得到与限定词相反或任意的 NULL 排序位置。2026-12-04 master 复验（t.id 含一个 NULL，ASC 默认 NULL 排末位）：`ORDER BY id`、`ORDER BY id NULLS FIRST`、`ORDER BY id NULLS LAST` 三者输出均为 `[1],[2],[3],[null]`，逐项相同。
- 潜在：NULLS FIRST/LAST 通常用于把 NULL 置于明确的展示位置；静默忽略使依赖该语义的报表与下游排序得到未声明的结果。

## 事件记录

None

## 处置

scheduled → change 2026-12-04-ms64-window-functions（Iteration 003 T15：ORDER BY 键装配处读 `nulls_first`，计划期点名拒绝，文案与窗口 ORDER BY NULLS 拒绝一致；该 Iteration 尚未实施）。本条目在 change 收尾时改 fixed → change。

- 2026-12-04 closed，scheduled → fixed → change 2026-12-04-ms64-window-functions：change 四个 Iteration 均 accepted 并收尾合回 master（merge commit ccb7655，master 4d73b24）。修复面：Iteration 003 T15，两装配点守卫读 `nulls_first` 计划期点名拒绝「NULLS FIRST/LAST is not supported in ORDER BY」（SQLSTATE 42601）——`build_query` ORDER BY 键闭包 `src/parser/planner/query.rs:1152` 与 `build_set_operation` 复合语句尾装配点 `:3230`，两处文案逐字节相同；无限定词对照行为零变化。核验（2026-12-04 master 4d73b24）：grep 确认两守卫与先行测试在场（`tests/window_function_test.rs::top_level_order_by_nulls_qualifier_is_named_rejected`）；实际运行 `cargo test --test window_function_test -- qualify_is_named_rejected window_clause_is_named_rejected top_level_order_by_nulls_qualifier_is_named_rejected --test-threads=1`，结果 `test result: ok. 3 passed; 0 failed`。

## 证据

- 调查正文（分支 changes/2026-12-04-ms64-window-functions commit 54d6038）：`.agents/changes/2026-12-04-ms64-window-functions/proposal.md`（R9、E13）、`iterations/000-initial/000-initial.md`（Investigation Facts「`OrderByExpr.nulls_first`（query.rs:1153）」、tasks.md T15「先行 RED：当前静默忽略」）。
- 复验（2026-12-04，master d42a1a9 重新构建 debug 二进制）：
  - 消费点缺失：`grep -rn 'nulls_first' src/` 零命中；`src/parser/planner/query.rs:2875` 起的键装配只读 `o.expr` 与 `o.asc`。
  - 行为复现：临时库 t(id) 值 `3,1,2,NULL`，三条查询均 exit 0 且输出相同：`SELECT id FROM t ORDER BY id` → `[1],[2],[3],[null]`；`ORDER BY id NULLS FIRST` → 同；`ORDER BY id NULLS LAST` → 同（限定词若生效，FIRST 与 LAST 必有一个把 NULL 移到首行）。
