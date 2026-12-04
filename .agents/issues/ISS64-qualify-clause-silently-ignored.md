# QUALIFY 子句解析后被静默忽略（不报错不生效）

- Status: closed
- Filed: 2026-12-04
- Source: Plan 实现调查（change 2026-12-04-ms64-window-functions，分支 changes/2026-12-04-ms64-window-functions commit 54d6038 产物）
- Environment: Linux WSL2 x64；Rust（cargo dev profile 本地构建）；sqlparser 0.44.0（crates.io）；master d42a1a9

## 缺陷描述

sqlparser 解析 `QUALIFY` 子句填充 `Query.qualify` 后，`src/parser/` 下仅 `src/parser/placeholder.rs:436` 的占位符遍历（`?` 参数替换）触达该字段，`src/parser/planner/query.rs::build_query` 不读取 `query.qualify`，全仓库无语义消费点。

- 预期：本产品暂不支持 QUALIFY 语义，按项目既定规范应计划期点名拒绝（与已关闭的 ISS50 聚合 OVER 静默丢弃同类缺陷面，ISS50 修复即采用点名拒绝）。
- 实际：带 QUALIFY 的查询按普通 SELECT 静默执行，返回全部行，退出码 0，无任何错误或提示。
- 位置：`src/parser/planner/query.rs::build_query`（`query.qualify` 无读取）。

## 影响

- 当前：书写 QUALIFY 的查询得到静默错误结果。2026-12-04 master 复验：`SELECT id FROM t QUALIFY ROW_NUMBER() OVER (ORDER BY id) = 1`（t 4 行）exit 0 返回全部 4 行，而非过滤到 1 行。
- 潜在：依赖 QUALIFY 过滤的典型形态（top-N-per-group）静默返回超集，污染下游查询与报表结果。

## 事件记录

None

## 处置

scheduled → change 2026-12-04-ms64-window-functions（Iteration 000 T5①：`query.qualify` 为 `Some` 时计划期点名拒绝「QUALIFY clause is not supported」）。修复已在该 change 分支 commit 55f4b2a 实施，未合入 master；本条目在 change 收尾时改 fixed → change。

- 2026-12-04 closed，scheduled → fixed → change 2026-12-04-ms64-window-functions：change 四个 Iteration 均 accepted 并收尾合回 master（merge commit ccb7655，master 4d73b24）。修复面：Iteration 000 T5①，`build_query` 对 `select.qualify.is_some()` 计划期点名拒绝「QUALIFY clause is not supported」（`src/parser/planner/query.rs:1531`）。核验（2026-12-04 master 4d73b24）：grep 确认守卫与先行测试在场（`tests/window_function_test.rs::qualify_is_named_rejected`）；实际运行 `cargo test --test window_function_test -- qualify_is_named_rejected window_clause_is_named_rejected top_level_order_by_nulls_qualifier_is_named_rejected --test-threads=1`，结果 `test result: ok. 3 passed; 0 failed`。

## 证据

- 调查正文（分支 changes/2026-12-04-ms64-window-functions commit 54d6038）：`.agents/changes/2026-12-04-ms64-window-functions/proposal.md`（R7、E2）、`iterations/000-initial/000-initial.md`（Investigation Facts、T5① Current behavior「`Query.qualify` 无消费（静默忽略）」）。
- 复验（2026-12-04，master d42a1a9 重新构建 debug 二进制）：
  - 消费点缺失：`grep -rn 'qualify' src/` 仅命中注释与 `src/parser/placeholder.rs:436` 占位符遍历；planner 目录无 `query.qualify` 读取。
  - 行为复现：临时库 t(id) 4 行，`rtsql <db> "SELECT id FROM t QUALIFY ROW_NUMBER() OVER (ORDER BY id) = 1"` → exit 0，返回 `[3],[1],[2],[null]` 全部 4 行（应过滤为 1 行）。
