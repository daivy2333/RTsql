# MS83 纯函数与决策模块形式化

- Status: active
- Outcome: MOD13 result、MOD12 table_stats、MOD08 diagnostics、MOD10 cli 的纯函数与有限决策面具有 Lean 契约模型与可验证定理，其可执行模型与现有 Rust 差分/属性测试对齐：值到 JSON 与游标批次状态机、统计汇总与左深连接叶序选择、诊断上限/过滤/统计/渲染/segment 指标、CLI 四格式渲染/转义/退出码/错误渲染/密钥缓存记录与 CSV 导入纯函数各自符合声明契约。
- Rationale: 四个模块的验证形态相同（有限决策表、纯函数、编解码与固定向量），独立可验收且互不依赖；合并为一个模型批次以模块目标分别构建和回归，避免为小模块各立一阶段。四者与解析、执行器、存储、事务、WAL 等状态机/代数内核故障域分离。
- Dependencies: MS82
- Scope: `Formal.Result`（`value_to_json` 分类映射、`SqlOutcome`/`ColumnMeta`/`SqlError` 形态、`RowCursor::next_batch` 批次与粘性错误状态机）；`Formal.TableStats`（`summarize` 行数/NULL/NDV 恒等式、左深连接代价与叶序最小代价/平手保序/`Insufficient`、会话级不落盘）；`Formal.Diagnostics`（配置门控、事件/摘要上限保留、`ScopeEnd` 严重级映射、阶段统计与等待账本、渲染形状、吞吐与最近秩 p95）；`Formal.Cli`（四格式渲染与转义、退出码与错误渲染分支、密钥缓存记录编解码与过期判定、CSV 导入类型转换、统计/分位数纯函数）；逐模块固定向量与属性测试对齐。
- Non-goals: 文件/进程/TTY/信号/时钟/并发/FFI/环境读取等 IO 面；serve/远程 CLI；DumpRestore（MS84）与 Network（MS94）；`tests/index_key_encoding_evaluation_test.rs` 之类设计评估材料不作生产 oracle；Rust 产品行为修改（对齐发现的缺陷按 M20 流程另行登记与承载）。
- Stable result: 四个模块的纯逻辑契约与定理成为后续行为变化的固定落点；对应 `Formal.<Module>` 目标可独立局部构建，Rust 差分/属性对齐可独立回归。
- Exit criteria: `Formal.Result`、`Formal.TableStats`、`Formal.Diagnostics`、`Formal.Cli` 的契约定理全部陈述并证明，无 `sorry`/`admit`/未批准 `axiom`，每条定理有可满足前提见证或边界向量；可执行模型固定向量与属性测试接入对应 Rust 测试并核对边界/拒绝路径：`src/result.rs` 与 `tests/result_consumption_test.rs`、`src/table_stats.rs` 与 `tests/table_statistics_test.rs`、`tests/diagnostics_facade_test.rs` 与 `tests/diagnostics_comparison_test.rs`、`src/cli/render.rs`/`src/cli/key_cache.rs` 模块内测试与 `tests/import_input_surface_test.rs` 纯函数面；README 映射表记录假设与未覆盖范围。验证：受影响目标逐目标串行局部构建 `lake build Formal.Result`、`lake build Formal.TableStats`、`lake build Formal.Diagnostics`、`lake build Formal.Cli`；完整 `lake build` 属全量验证，执行前取仓库级锁 `<git-common-dir>/full-test.lock` 并按项目 Runbook 等待策略执行；Rust 侧差分/属性对齐测试按 M19 分批、每批 `--test-threads=1`、批间串行。
- Related changes: `2026-12-20-lean-formal-verification`
- Consumes: None
- Split signals: 任一模块的模型需要扩展为独立状态机/协议或单模块证明与对齐工作量超过本批一半时，拆出该模块为独立里程碑；若某模块的现有测试不足以作为对齐 oracle，先补齐该模块的对齐测试设计，不把未覆盖面写成模型已对齐；若 `Value` 共享契约前提未冻结，受影响模块等待 MS82 契约冻结。
