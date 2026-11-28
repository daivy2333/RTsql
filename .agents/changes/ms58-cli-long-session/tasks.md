# 任务与 Iteration Plan

- 状态：已闭合，Gate 2 已通过（2026-11-28 用户批准计划）。
- 需求与场景：`proposal.md`。设计：`design.md`。
- 当前展开的 Iteration：000（`iterations/000-initial/000-initial.md`）。

## 任务清单

| ID | 可验证结果 | 需求 / 场景 | 依赖 | Iteration |
|---|---|---|---|---|
| T1 | 旧三段表退出 | R12 / S20 | None | 000 |
| T2 | 会话入口与打开 | R1、R2 / S2 | T4 | 001 |
| T3 | 输入、语句终止与提示符 | R3 / S1、S3、S4、S5、S25 | T2 | 001 |
| T4 | 逐条语句执行器提取与会话状态保持 | R4、R5、R2 / S6、S7、S21、S22、S23、S24 | T1 | 001 |
| T5 | 出错策略与收尾 | R6、R7 / S8、S9、S10 | T3 | 001 |
| T6 | 信号 | R8 / S11、S12 | T5 | 001 |
| T7 | 元命令 | R9 / S13、S14、S15、S26 | T5 | 002 |
| T8 | 诊断元命令 `.timer` | R10 / S16 | T7 | 002 |
| T9 | 卸下附加库 `.detach` | R11 / S17、S18、S19 | T7 | 002 |
| T10 | 文档与 `--help` | R13 / S27 | T7、T8、T9 | 002 |

每个任务的完整 Task Definition 写在所属 Iteration 的 Cycle 里。下表是全部任务的执行依据摘要；后续 Iteration 展开时，Plan 以当时的代码补齐细节。

## 任务执行依据摘要

### T1 旧三段表退出

- Targets：`src/profiling.rs`（删除）、`src/lib.rs`、`src/pipeline.rs`、`src/executor/index_scan.rs`、`src/executor/index_scan_all.rs`、`src/database.rs`、`src/cli/mod.rs::run_sql`、`src/diagnostics.rs`（注释）、`tests/` 与 `benches/` 的调用点。逐项见 `design.md` D12。
- Current：`RTSQL_PROFILING` 已设置时，主命令与 import 向 stderr 输出 parse / plan / execute 三段表。
- Required：任何入口都不再输出该表；统一诊断在采集打开时的阶段采集不变；`rtsql::profiling` 与 `profiling: bool` 形参删除。
- First test：`tests/cli_main_profiling_test.rs`，先把断言改成「设置变量时 stderr 没有 `Time (µs)`、结果与错误不变」，观察 RED。

### T2 会话入口与打开

- Targets：`src/cli/mod.rs` 的 `execute_command`、`execute_main_command`，从 `execute_command_inner_mode` 拆出的 `open_with_env` 与 `finish`，新增 `resolve_main_db_path`、`execute_session_command`；新文件 `src/cli/session.rs` 的 `run_session` 骨架与 `spawn_stdin_reader`。
- Current：`rtsql <db>` 返回 exit 2，不解析口令。
- Required：进入会话；打开选项、存在性检查与失败文案同 one-shot；无参数仍 exit 2；打开与收尾和 one-shot 共用（`design.md` D8），one-shot 的收尾语义由既有单测继续覆盖。
- First test：`tests/cli_test.rs` 里 `test_missing_sql_arg_exit_2` 改为 `db_without_sql_enters_session`：库不存在、stdin 为空设备时 exit 1 且 stderr 含 `rtsql new` 提示。

### T3 输入、语句终止与提示符

- Targets：`src/cli/session.rs` 的 `split_statement`、`Boundary`、主循环的输入分支与提示符。
- Current：无。
- Required：`design.md` D2、D3、D6。
- First test：`tests/cli_session_test.rs::script_runs_to_eof`；单元 `session::tests::split_statement_*`。

### T4 逐条语句执行器提取与会话状态保持

- Targets：`src/cli/mod.rs` 的 `StatementContext`、`StatementFailure`、`execute_statement`、`CliStreams`、`GlobalStreams`、`run_sql`、`rollback_session`、`render_error`；`src/cli/session.rs` 的语句执行。
- Current：语句循环只存在于 one-shot 的 `run_sql`，事务与附加库注册随调用结束。
- Required：one-shot 输出与错误文案逐字节不变；会话内语句复用同一条路径，事务与附加库跨语句保持。
- First test：`tests/cli_session_test.rs::explicit_transaction_spans_statements`。重构部分按 TDD 重构分支：改前基线 GREEN，改后同一组 GREEN。

### T5 出错策略与收尾

- Targets：`src/cli/session.rs` 的失败策略与结束回滚。
- Current：无。
- Required：`design.md` D6 的失败策略与结束回滚（含 TTY 的错误渲染，D5）。
- First test：`tests/cli_session_test.rs::non_tty_stops_at_first_failure`；单元 `session::tests::interactive_continues_after_failure`。

### T6 信号

- Targets：`src/cli/session.rs` 的 `SignalSource`、信号竞争与处理；`src/cli/mod.rs` 的 `os_signal`。
- Current：无。
- Required：`design.md` D7。
- First test：`tests/cli_session_test.rs::sigint_at_prompt_exits_130`；单元 `session::tests::interactive_sigint_interrupts_statement_and_rolls_back`。

### T7 元命令

- Targets：`src/cli/session.rs` 的元命令分派与 `.quit`、`.help`、`.mode`、`.tables`、`.schema`、`.databases`。
- Current：无。
- Required：`design.md` D10。
- First test：`tests/cli_session_test.rs::mode_switches_output_and_error_rendering`。

### T8 诊断元命令 `.timer`

- Targets：`src/pipeline.rs` 的 `with_statement_summary` 与渲染私有函数；`src/diagnostics.rs` 的 `StatementScope::discard`、`StageTimer`；`src/cli/mod.rs::execute_statement` 的阶段计时；`src/cli/session.rs` 的 `.timer` 与包装。
- Current：会话路径没有语句作用域，没有阶段耗时输出。
- Required：`design.md` D9。
- First test：`tests/cli_session_test.rs::timer_prints_stage_timing`。

### T9 卸下附加库 `.detach`

- Targets：`src/cli/session.rs` 的 `.detach`；`src/cli/mod.rs` 的 `AttachSession`。
- Current：附加库只能在会话结束时关闭。
- Required：`design.md` D11。
- First test：`tests/cli_session_test.rs::detach_releases_alias_and_lock`。

### T10 文档与 `--help`

- Targets：`README.md`、`README.zh-CN.md`、`rtsql-docs/SKILL.md`、`src/cli/mod.rs` 的 clap 文案。
- Current：文档写「没有交互式 REPL」「没有 DETACH」，并把 `DETACH` 列为 SQL 语句。
- Required：`design.md` D13。
- First test：`grep -c 'interactive REPL' README.md`，当前输出 1，目标 0。

## Iteration Plan

### Iteration 000: 旧三段表退出

- Tasks: T1
- Depends on: None
- Stable result: `RTSQL_PROFILING` 在任何入口都不再产生输出。`rtsql::profiling` 模块与 `profiling: bool` 形参消失，全部调用点随签名调整。统一诊断在采集打开时的阶段采集与渲染不变。
- Verification boundary: 受影响回归集（默认档）。`cargo test -j 2 --lib --bins -- --test-threads=1`；8 个签名受影响的测试文件、2 个断言被改的测试文件与经 one-shot 真实入口的 CLI 测试文件按 M19 分批；`cargo clippy -j 2 --offline --locked --all-targets` 退出码 0（全部 tests 与 benches 类型检查通过）；可归因质量门（`design.md` D14）。不跑全量套件：不改页格式、伴生文件格式、锁与生命周期原语，公共签名变更由编译器覆盖全部调用点。
- Diagnostic boundary: 失败时只查 `src/pipeline.rs` 的阶段计时、两个索引扫描执行器的子阶段、`run_sql` 的语句执行，以及被改断言的三个测试文件。
- Non-goals: 会话、诊断元命令、文档。

### Iteration 001: 会话入口与语句循环

- Tasks: T2, T3, T4, T5, T6
- Depends on: Iteration 000
- Stable result: `rtsql <db>` 有一个可用的非 TTY 会话：逐条执行，事务与附加库跨语句保持，遇错即停，结束时有回滚与关闭，信号退出码成立。TTY 分支经四个接缝可做单元验证。one-shot 的输出逐字节不变。
- Verification boundary: 受影响回归集（默认档）。`--lib --bins` 批（含 `session` 单元测试）；`cli_session_test`、`cli_test`、`attach_session_test`、`tx_statement_test`、`busy_timeout_test`、`readonly_session_test` 一批；关闭组合构建门 C2（`cli,network`）与 C3（`network,crypto`）的 `cargo check --lib --bins`；可归因质量门（`design.md` D14）。不跑全量套件，理由同 Iteration 000。
- Diagnostic boundary: 入口分派、读线程、语句终止、逐条执行器、收尾、信号六个接缝各自有单元或真实入口的用例定位。
- Non-goals: 元命令（结束方式只有 EOF）、`.timer`、`.detach`、文档。

### Iteration 002: 元命令、诊断出口、卸下附加库与文档

- Tasks: T7, T8, T9, T10
- Depends on: Iteration 001
- Stable result: 首批元命令、`.timer` 与 `.detach` 可用。统一诊断是会话唯一的性能观察出口。文档与 `--help` 反映会话。里程碑范围里除行编辑与历史层的部分全部完成。
- Verification boundary: 变更收尾验证，受影响回归集（默认档）。`--lib --bins` 批；经二进制真实入口的全部测试文件（执行时用 `grep -l 'CARGO_BIN_EXE_rtsql' tests/*.rs | sort` 枚举）加上 8 个签名受影响与 2 个断言被改的文件，按 M19 每批不超过 11 个目标；`cargo clippy -j 2 --offline --locked --all-targets` 退出码 0；可归因质量门（`design.md` D14）；关闭组合构建门 C2、C3，以及 `cli_session_test` 在 C3 下运行 0 个用例。不跑全量套件，理由同 Iteration 000。
- Diagnostic boundary: 元命令分派与各命令、诊断包装、`.detach`、文档。
- Non-goals: 行编辑与历史层（拆为后续变更）。

### 平衡审计

- 三个 Iteration 各有一个可独立验收的稳定结果和互不重叠的故障域：旧出口删除、会话生命周期、命令面与文档。
- Iteration 000 没有因编号为 000 而承载整个变更。它独立成轮的理由是它横跨 pipeline、执行器、库入口与测试面，并且先删掉旧分支可以让后面的提取从干净的路线上起步。
- Iteration 001 最重，但五个任务共用同一个循环：入口、输入、执行、收尾、信号相互依赖，拆开后任何一半都不能独立验收。
- Iteration 002 的四项都只是在已有循环上加分派，用同一个真实入口验收。里程碑的拆分信号（卸下附加库或诊断出口收口不能用同一次会话验收）没有触发。

## Requirements Traceability Matrix

| Requirement | Task | First Test |
|---|---|---|
| R1 | T2 | `tests/cli_test.rs::db_without_sql_enters_session` |
| R2 | T2、T4 | `tests/cli_session_test.rs::readonly_session_rejects_writes` |
| R3 | T3 | `tests/cli_session_test.rs::script_runs_to_eof` |
| R4 | T4 | `tests/cli_session_test.rs::explicit_transaction_spans_statements` |
| R5 | T4 | `tests/cli_test.rs::test_multi_statement_sequential_render`（重构前后 GREEN）与 `tests/cli_session_test.rs::cross_database_read_write_in_session` |
| R6 | T5 | `tests/cli_session_test.rs::non_tty_stops_at_first_failure`；单元 `session::tests::interactive_continues_after_failure` |
| R7 | T5 | `tests/cli_session_test.rs::eof_rolls_back_open_transaction`；既有 `cli::tests::attached_close_failure_preserves_primary_status` |
| R8 | T6 | `tests/cli_session_test.rs::sigint_at_prompt_exits_130` |
| R9 | T7 | `tests/cli_session_test.rs::mode_switches_output_and_error_rendering` |
| R10 | T8 | `tests/cli_session_test.rs::timer_prints_stage_timing` |
| R11 | T9 | `tests/cli_session_test.rs::detach_releases_alias_and_lock` |
| R12 | T1 | `tests/cli_main_profiling_test.rs::main_command_pk_scan_ignores_profiling_env` |
| R13 | T10 | `grep -c 'interactive REPL' README.md` 输出 0 |

没有 `Missing`，没有 `Simplified`。

## 场景到测试的落点

| 场景 | 验证入口 |
|---|---|
| S1、S3、S4、S5、S25 | `tests/cli_session_test.rs`（真实入口，管道 stdin） |
| S2 | `tests/cli_test.rs` |
| S6、S7、S22、S24 | `tests/cli_session_test.rs` |
| S8 | `tests/cli_session_test.rs` |
| S9 | `src/cli/session.rs` 单元测试（交互分支） |
| S10 | 既有 `src/cli/mod.rs` 单元测试 `attached_close_failure_preserves_primary_status`，经共用的 `finish` |
| S11 | 非 TTY：`tests/cli_session_test.rs`；TTY：`src/cli/session.rs` 单元测试 |
| S12 | `tests/cli_session_test.rs` |
| S13、S14、S15、S16、S26 | `tests/cli_session_test.rs` |
| S17 | `tests/cli_session_test.rs`（别名复用，另一进程在会话存活时打开该文件） |
| S18、S19 | 非 TTY 部分 `tests/cli_session_test.rs`；「仍注册、事务仍在」部分 `src/cli/session.rs` 单元测试 |
| S20 | `tests/cli_main_profiling_test.rs`、`tests/diagnostics_statement_test.rs` |
| S21、S23 | `tests/cli_session_test.rs` |
| S27 | 通用工具单步管道（`grep`） |
