# MS96 管道入口决策与错误合同

- Status: planned
- Outcome: MOD02 pipeline 的入口决策表、SQLSTATE/存储错误映射、计划缓存键与失效规则、显式事务 DDL 拒绝矩阵与隐式 DML 事务包裹抽象顺序具有 Lean 契约模型与定理；以 MS68/MS69/MS70/MS71 合并后的写闸门/终局/显式事务 DDL 与错误合同为基线重定；与决策表属性测试及场景测试对齐。
- Rationale: 管道模块是另一跨模块协调器，串联解析分类、存储错误映射、事务状态与错误合同；MS68/MS69 改变写闸门与隔离基线、MS70 改变事务终局、MS71 改变显式事务 DDL 与 SQLSTATE 合同，均会改变入口决策与拒绝矩阵，必须以合并后的契约为基线。验证面为有限决策表与抽象顺序，不把执行器内部、异步 I/O 与缓存并发写成已验证。
- Dependencies: MS68, MS69, MS70, MS71, MS82, MS85, MS88, MS90
- Scope: `Formal.Pipeline`：`write_shape_classification_relations`（写形状分类、行产分类与 DML 目标分类互洽）、`readonly_rejection_soundness`（只读拒绝当且仅当只读库且写计划、SQLSTATE 25006 点名类型且不进执行/闸门）、`storage_sqlstate_table_total`（StorageError 变体到 SQLSTATE 的完整映射）、`explicit_tx_ddl_rejection_matrix`（显式事务中按 MS71 后的 DDL 拒绝集在副作用前返回 0A000，允许集与拒绝集分界）、`placeholder_gate_before_plan`（多语句与占位符计数门在计划前拒绝、缓存仅 Query）、`PlanError::sqlstate` 全变体表、计划缓存键归一化/缓存资格/schema version 递增与清缓存、隐式 DML 事务 begin/commit/rollback 失败回滚的抽象顺序；与 MS85 分类、MS88 存储错误分类、MS90 事务状态交互。对齐 `tests/pipeline_test.rs`、`tests/plan_cache_test.rs`、`tests/tx_statement_test.rs`、`tests/readonly_session_test.rs`、`tests/param_binding_test.rs` 的决策断言及 SQL 差分入口场景。
- Non-goals: sqlparser 解析实现、计划构建/代价/执行器内部、异步 ATTACH 打开与跨库路由 I/O、DashMap 并发与缓存性能、WAL 持久化、查询内存预算实际分配、诊断计时；MS71 实现；Rust 产品行为修改（对齐发现的缺陷按 M20 流程另行登记与承载）。
- Stable result: 管道入口决策、错误 SQLSTATE 与事务边界抽象顺序在合并后基线上稳定，后续入口与错误合同变化有明确模型与对齐落点。
- Exit criteria: 前置条件：MS68、MS69、MS70、MS71 已收尾合并，写闸门/终局/DDL/错误合同与对应测试已重定，MS85/MS88/MS90 契约可用；六组定理全部证明，无 `sorry`/`admit`/未批准 `axiom`，全变体决策表穷举覆盖且拒绝/允许两侧均有边界见证；决策表属性测试与场景对齐通过；README 记录 SQLite/计划器外部行为假设与不可覆盖的异步/I/O/并发面；边界：MOD02 属抽象状态机类模块，只声明「模型在假设范围内满足定理 + 场景测试对齐」，不得声称实现已被验证。验证：受影响目标局部构建 `lake build Formal.Pipeline`；完整 `lake build` 属全量验证，执行前取仓库级锁 `<git-common-dir>/full-test.lock` 并按项目 Runbook 等待策略执行；Rust 侧差分/属性对齐测试按 M19 分批、每批 `--test-threads=1`、批间串行。
- Related changes: None
- Consumes: None
- Split signals: 若 MS68/MS69/MS70/MS71 合并后拒绝矩阵/SQLSTATE 合同变化超过单阶段冻结范围，等待其收尾并重定；若决策表/错误映射与隐式事务/缓存模型形成两个独立稳定结果，拆分；若异步/I/O/缓存并发需要独立状态机，记录为普通测试范围并回报。
