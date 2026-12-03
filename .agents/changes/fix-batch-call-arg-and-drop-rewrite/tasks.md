# tasks — fix-batch-call-arg-and-drop-rewrite

需求、场景与 Issue 映射见 `proposal.md`；方案决定见 `design.md`。本文承载任务分配、Iteration Map、RTM 与验证分级。

## 任务清单

| Task | 内容 | Iteration |
|---|---|---|
| T1 | R1 先行测试组：caller_operation_test 新用例（负数 Int/Float 接受 + 边界拒绝面），观察 RED | 000 |
| T2 | R1 实现：`build_call` 折叠臂 + doc comment 同步，GREEN + 受影响回归 | 000 |
| T3 | R3 注入点：第 N 次数据页写失败模块 + 自身单元测试 | 001 |
| T4 | R2 先行测试组：W3b 崩溃窗 RED、W2 形态 RED、幂等/收敛/防呆/兼容见证，锚定现状 | 001 |
| T5 | R2 实现：改写幂等化、发布流判据、WAL 0x0E、登记/恢复穿线、孤儿清理，GREEN | 001 |
| T6 | R2 收尾验证：受影响回归集 + 全量分批串行 | 001 |

## Iteration Plan

### Iteration 000: CALL 实参接受负数字面量（ISS60 关闭）

- Tasks: T1, T2
- Depends on: None
- Stable result: `CALL name(-<数值字面量>, …)` 直传负 `Value`；边界拒绝面（非数值/`-?`/`+1`/列引用/聚合/子查询）逐形态见证且全绿；`caller_operation_test` 与占位符通道回归通过。
- Verification boundary（受影响回归集）: `cargo test --test caller_operation_test -- --test-threads=1`、`cargo test --test caller_operation_tx_test -- --test-threads=1`、`cargo test --lib -- --test-threads=1`（parser 单元含 error 映射与占位符计数）。改动面为单文件单符号计划臂，不触及跨模块公共面 ⇒ 不预算全量套件。
- Diagnostic boundary: 失败排查限于 `src/parser/planner/mod.rs::build_call` 与 `tests/caller_operation_test.rs` 新用例；折叠语义对照先例 `src/parser/planner/expression.rs` `UnaryOp::Minus` 臂。
- Non-goals: `+1` 折叠、表达式白名单（proposal 明确不做）。

### Iteration 001: DROP COLUMN 目录发布重跑幂等收敛（ISS61 关闭）

- Tasks: T3, T4, T5, T6
- Depends on: Iteration 000（分支序；无代码依赖，仅避免同分支并行实施）
- Stable result: 安装块任一目录步骤失败后，通道 A/通道 B 重跑从任意部分中间态收敛到目标终态；正常路径字节行为不变；陈旧意图不再改目录；W3b/W2 确定性复现 GREEN；旧格式意图记录 fallback 见证通过。
- Verification boundary（收尾验证分级：**全量分批串行**）: 判定依据——改动触及跨模块公共面（WAL 记录编码新增类型 0x0E、恢复通道、目录改写共享机制），符合公共规则 › 验证 的全量预算第一类。执行配方按 M19/`.agents/runbooks/m19-batched-full-regression.md`：目标按字典序分批（8–12 目标/批），每批 `cargo test … --test … -- --test-threads=1`，批间顺序执行；结论记录各批 passed/failed。受影响回归集（T6 内先行定向）: `ddl_catalog_transactional_test`、`ddl_layout_publication_test`、`drop_persistence_test`、`ddl_crash_recovery_test`、`wal` 相关 record/recovery 目标、`check` 约束存活清单相关目标、`check_integrity` 目标。
- Diagnostic boundary: 失败排查限于 design.md D2–D6 列出的符号（catalog.rs 改写函数、table_manager.rs 发布流、wal/record.rs 编解码、wal/recovery.rs Step 1.5、executor/alter_table.rs 登记段、注入模块）；改写语义对照 ms37 归档 design 的 A22。
- Non-goals: 失败原子化、checkpoint 九步窗、存量损坏修复（proposal 明确不做）。

## 平衡审计

- 拆分依据：两缺陷异域（parser 实参编译 vs storage 目录改写）、故障域不同（错误语义面 vs 持久化失败面）、验证面不同（`caller_operation_test` vs DDL/恢复/全量），满足「多个可独立验收结果、不同故障域或无关验证时拆分」。
- Iteration 000 体量小但形成完整可交付结果（一个接受面收窄 + 全套边界见证），经审计保留独立 Iteration，不与 storage 域合并。
- Iteration 001 内 T3（注入点）单独成 task：它是 T4 RED 的基础设施，先行落地并可独立验证（自身单元测试）；T4（RED 组）与 T5（实现 GREEN）分立为 TDD 两轮；T6 收尾验证独立成 task 以承载全量分批结论。
- 首个 Iteration 不承载整个 change：000 只含 parser 面，storage 面全部在 001。

## Requirements Traceability Matrix

| Requirement | Scenario | Task | First Test |
|---|---|---|---|
| R1 | S1.1, S1.2 | T1→T2 | `caller_operation_test.rs` 负数字面量接受用例（RED：0A000 现状） |
| R1（边界拒绝面） | S1.3–S1.6 | T1→T2 | 同文件边界拒绝形态用例（变更前 GREEN，改后保持 GREEN） |
| R1（组合/兼容） | S1.7, S1.8 | T2 | 折叠+占位符并存用例；空注册表 42883 既有见证沿用 |
| R2 | S2.2 | T4→T5 | `ddl_layout_publication_test.rs` W3b 崩溃窗用例（RED：目录损坏） |
| R2 | S2.3 | T4→T5 | W2 形态用例（RED：checkpoint 重跑删错行） |
| R2 | S2.1, S2.4, S2.6, S2.9 | T5/T6 | 既有回归面（ddl_catalog_transactional / drop_persistence / ddl_crash_recovery）+ 新幂等见证 |
| R2（收敛/防呆/兼容） | S2.5, S2.7, S2.8 | T4→T5 | 部分态收敛单元见证、陈旧意图防呆用例、v1 记录 fallback 用例 |
| R3 | —（测试基础设施） | T3 | 注入模块单元测试（默认不生效/路径限定/第 N 次消费/一次自清除） |

无 Simplified 行：R1/R2/R3 全部映射到 task 与先行测试，无需求裁剪。

## 交付与收尾

- 每 Iteration 完成后由 docs-maintainer 同步 ISS60/ISS61 处置栏（fixed → 本 change）——不在本 change 分支上执行（issue 条目在主仓库）。
- change 收尾（Review Result `accepted`）后 merge 回主分支，产物入第二父。
