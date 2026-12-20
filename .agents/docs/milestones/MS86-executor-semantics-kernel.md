# MS86 执行器语义内核

- Status: planned
- Outcome: MOD04 executor 的纯语义内核具有 Lean 契约模型与定理，并与 SQL 测试/差分对齐：三值谓词与 LIKE，Value 相等/序/算术语义与 Decimal 规范形，日期时间日历与写入强制转换，聚合状态折叠，排序比较器；共享 `Value` 契约前提以 ISS107 修复后语义为准。
- Rationale: 执行器拆为语义内核与高级算子/写路径两个可独立验收的稳定结果：内核为谓词、值、日期、聚合与排序提供共享语义，后续集合/窗口/递归/写路径模型依赖它；以内核独立验证避免单阶段过重。
- Dependencies: MS82
- Scope: `Formal.Executor` 内核部分：`three_valued_logic_and_like`、`value_eq_order_contract`、`decimal_arithmetic_and_canonical`、`aggregate_state_fold`、`datetime_calendar_contract`；包括 NULL 三值真值表、LIKE 模式语言匹配、Int/Float/Decimal 提升与比较、有限域内算术与溢出界、聚合 COUNT/SUM/AVG/MIN/MAX/COUNT DISTINCT/GROUP_CONCAT 的 NULL 跳过与空集结果、日期/时间解析格式化与日历运算、写入强制转换。对齐 `tests/value_test.rs`、`tests/predicate_test.rs`、`tests/sort_test.rs`、`tests/aggregate_test.rs`、`tests/aggregate_extension_test.rs` 及 SQL 差分白名单内相关片段。所建模的 Value 相等、聚合去重与分组语义以 ISS107 修复后的契约为准（IEEE 相等：NaN ≠ NaN、-0.0 = 0.0；哈希输入映像 -0.0 归一为 +0.0，NaN 的 Eq 自反性例外显式记录），不把修复前哈希不一致行为固化为定理前提。
- Non-goals: DISTINCT/集合运算、窗口函数、递归 CTE、约束写路径门序与 upsert 仲裁（MS87）；执行器 I/O、计划构建与代价、性能与内存分配；sqlparser 行为；Rust 产品行为修改（对齐发现的缺陷按 M20 流程另行登记与承载）。
- Stable result: 谓词、值、日期、聚合与排序的语义契约稳定可验证，MS87 及管道/存储相关模型可依赖该内核。
- Exit criteria: 五组定理全部证明，无 `sorry`/`admit`/未批准 `axiom`，前提范围（有限域、无溢出、NULL/NaN/零边界）逐条记录且有可满足见证与边界向量；可执行模型向量/属性测试接入对应 Rust 测试并通过，SQLite 差分作为端到端补充且不覆盖有意的白名单分歧；README 记录假设与不可声称范围（如浮点求和顺序依赖输入序、SQLite 白名单外分歧）。验证：受影响目标局部构建 `lake build Formal.Executor`（本阶段覆盖内核导入面）；完整 `lake build` 属全量验证，执行前取仓库级锁 `<git-common-dir>/full-test.lock` 并按项目 Runbook 等待策略执行；Rust 侧差分/属性对齐测试按 M19 分批、每批 `--test-threads=1`、批间串行。
- Related changes: None
- Consumes: ISS107
- Split signals: 若日期时间或 Decimal 算术的证明/对齐规模超过内核其余部分，拆出独立子阶段；若 SQLite 差分出现需裁定的语义分歧，停止并回报；若 Value 共享契约前提变化，回到 MS82 重定。
