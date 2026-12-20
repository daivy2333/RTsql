# MS85 解析规则核

- Status: ready
- Outcome: MOD03 parser 的纯规则内核具有 Lean 契约模型与定理，并与解析测试的规则断言对齐：占位符计数/按文本序编号/幂等与形态拒绝，事务与 ATTACH 语句分类，关联外层引用判定，CHECK 深度守卫与语法域拒绝，外键 MATCH 拼写点名拒绝，RENAME 视图/CHECK 文本改写不动点，DEFAULT 声明期校验与 `PlanError` SQLSTATE 分类表。
- Rationale: 解析规则核是管道入口决策、错误分类与后续模块共享的上游纯规则面；改动面和验证面集中在 SQL 文本/AST 规则表，与执行器、存储代数内核分离。独立阶段可在共享层之后立即交付。
- Dependencies: MS82
- Scope: `Formal.Parser`：占位符计数/编号顺序一致性与幂等、占位符拒绝矩阵（DDL 位置、混合形态、`$0`、非法形态、稀疏 `$N`）；`fk_match` 点名拒绝状态机与触发边界；CHECK 深度上限与子查询/函数/占位符/限定列拒绝，RENAME 定点改写；事务/ATTACH 分类与错误；`is_outer_reference` 谓词；DEFAULT 声明期校验；`PlanError` 的 SQLSTATE 全变体表。对齐 `tests/param_binding_test.rs`、`tests/planner_test.rs`、`tests/foreign_key_test.rs` 的 MATCH 段、`tests/alter_constraint_evolution_test.rs` 的 CHECK 深度段与模块内纯规则测试。
- Non-goals: sqlparser 0.44 tokenizer/parser/AST `Display` 自身行为（作为外部假设记录，不证明）；完整计划构建、优化器、目录查询与执行器；错误文案逐字节格式与性能分配；Rust 产品行为修改（对齐发现的缺陷按 M20 流程另行登记与承载）。
- Stable result: 解析规则的拒绝/分类/改写契约可由本地目标独立验证，管道入口与规划相关模型以该规则契约为上游前提。
- Exit criteria: `Formal.Parser` 规则核定理全部证明，无 `sorry`/`admit`/未批准 `axiom`，每条拒绝定理有独立反例向量与边界实例；占位符/分类/FK MATCH/CHECK 拒绝/改写不动点的固定向量与属性测试接入对应 Rust 测试并通过；README 记录 sqlparser 与 `Expr::to_string` 不动点的外部假设及不可声称范围；外部依赖假设变更时重查目标。验证：受影响目标局部构建 `lake build Formal.Parser`；完整 `lake build` 属全量验证，执行前取仓库级锁 `<git-common-dir>/full-test.lock` 并按项目 Runbook 等待策略执行；Rust 侧差分/属性对齐测试按 M19 分批、每批 `--test-threads=1`、批间串行。
- Related changes: `2026-12-20-lean-formal-verification`
- Consumes: None
- Split signals: 若占位符规则、分类规则与 CHECK 改写规模超过单阶段容量或需要不同 oracle，按规则面拆分；若 sqlparser 升级/方言变化破坏改写不变点假设，停止并回报重定基线；若 FK MATCH 扫描与解析器行为耦合超出可抽象边界，缩小为已被测试覆盖的规则面并记录缺口。
