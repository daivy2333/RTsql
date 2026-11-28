# Iteration 000 / Cycle 000: 旧三段表退出

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T1
- Inherited scope: 需求 R12 与场景 S20（`proposal.md`）；设计 D12（`design.md`）。
- Excluded scope: 会话入口、元命令、诊断元命令、卸下附加库、用户文档；给 one-shot 或 import 增加替代的诊断开关（`proposal.md` A13）；`src/cli/lifecycle.rs` 的任何逻辑改动。

**Objective**

`RTSQL_PROFILING` 在主命令、import 与库入口上都不再产生输出，也不提示。`rtsql::profiling` 模块与只为它存在的 `profiling: bool` 形参删除，全部调用点随签名调整。未设置该变量时输出逐字节不变；统一诊断在采集打开时的阶段采集与渲染不变。

**Investigation Facts**

- Starting point: 分支 `changes/ms58-cli-long-session` @ `8146d49`，产品代码与 `master` @ `6c83ac7` 相同。Linux x86_64（WSL2），cargo 1.99.1 / rustc 1.99.1，32 逻辑核、7.6 GiB 内存。构建用 `-j 2`，测试一律 `-- --test-threads=1`（M19）。
- 变更前验证（2026-11-28，本基点）：
  - `cargo test -j 2 --lib -- --test-threads=1`：486 passed / 0 failed / 1 ignored，exit 0。
  - `cargo test -j 2 --test cli_main_profiling_test --test diagnostics_statement_test --test ms53_allocator_measure --test cli_test --test attach_session_test --test tx_statement_test -- --test-threads=1`：依次 10/0、14/0、1/0、162 passed/0 failed/2 ignored、11/0、21/0，exit 0。`cli_test` 一批约 136 秒。
  - cargo 会打印一行宿主告警 `/home/daivy/.cargo/config is deprecated in favor of config.toml`，来自宿主配置，与代码无关。
  - `cargo fmt --check` 退出码 1，`cargo clippy --offline --locked --all-targets -- -D warnings` 退出码 101。这是基点上的既有状态，与本变更无关（`design.md` D14）。本 Cycle 所涉文件的基线如下。
    - 格式差异位置：`src/cli/mod.rs` 1 处（`:529`）；`src/database.rs` 2 处（`:579`、`:646`）；`tests/diagnostics_statement_test.rs` 4 处（`:782`、`:812`、`:833`、`:857`）；`tests/ms53_allocator_measure.rs` 1 处（`:94`）。其余所涉文件 0 处。
    - clippy 诊断：`src/pipeline.rs` 1 条（`match expression looks like matches! macro`）；`src/diagnostics.rs` 3 条（`this function has too many arguments (8/7)`、`redundant closure`、`manually reimplementing div_ceil`）。其余所涉文件 0 条。
- Current-State Evidence:

**旧出口本体**

- `src/profiling.rs`（65 行，整文件删除）：任务局部 `PROFILING_DATA: Arc<Mutex<HashMap<&'static str, Duration>>>`；`init_profiling`（空函数）；`record_time(stage, duration)`；`get_timings()`；`print_timings(total)` 向 stderr 打印表头 `Stage                    | Time (µs) | % Total`、各行与一行 `Total`；`is_profiling_enabled()` 即 `std::env::var("RTSQL_PROFILING").is_ok()`；`with_profiling_scope(fut)` 只负责建立任务局部作用域。
- `src/lib.rs:16` `pub mod profiling;`（删除）。README 两份、`rtsql-docs/SKILL.md`、`install.sh` 里没有 `RTSQL_PROFILING` 的字样，用户文档不需要为删除而改。

**`src/pipeline.rs` 的触点**

- `:23-25` `use crate::profiling::{init_profiling, is_profiling_enabled, print_timings, record_time, with_profiling_scope};`。
- `:119-145` `execute_with_params`：`let profiling = is_profiling_enabled(); let diagnostics = database.diagnostics_collecting();`。`profiling` 为真时用 `with_profiling_scope` 包住 `execute_inner`（`diagnostics` 也为真时再套 `with_statement_stages`）；否则 `diagnostics` 为真时 `with_statement_stages(execute_inner(...))`；否则直接 `execute_inner`。
- `:205-221` `plan_stage(database, sql, stmt, profiling: bool)`、`:229-245` `plan_stage_uncached(...)`、`:253-262` `plan_stage_routed(database, sql, stmt, profiling: bool, route, routed)`，三者把 `profiling` 传给 `plan_stage_impl`。
- `:266-272` `submetric_start(profiling) -> Option<Instant>`：`profiling` 为真取 `Some(Instant::now())`，否则 `stage_instant()`。
- `:275-281` `record_measured_submetric(profiling, module, name, start)`：`let elapsed = start.elapsed(); if profiling { record_time(name, elapsed); } record_stage(module, name, elapsed);`。
- `:285-443` `plan_stage_impl(..., profiling: bool, route, routed, cache_put)`：四处 `table_metadata_lookup` 的成对测量，分别在 CTAS 臂（`:299-312`）、CREATE VIEW 臂（`:335-346`）、ANALYZE 臂（`:350-373`）、默认臂（`:377-426`）。
- `:496-502` `execute_stage(database, plan, profiling: bool)` 委托 `execute_stage_routed(database, plan, profiling, &RoutedTables::new())`；`:506-511` `execute_stage_routed(database, plan, profiling: bool, routed)`。其内部：CTAS 臂 `:611` 调 `execute_ctas_routed(database, node, profiling, routed, &budget)`；InsertSelect 臂 `:642-644` 递归 `execute_stage_routed(database, normalized, profiling, routed)`；DML 臂的子指标在 `:696`、`:719`、`:722`、`:725`；查询臂的在 `:771`、`:786`、`:789`、`:792`。
- `:996-1002` `execute_ctas_routed(..., profiling: bool, routed, budget)`；子指标在 `:1025`、`:1040`、`:1043`、`:1071`。
- `:1525-1577` `execute_inner`：`:1530` 取开关；`:1535` `enter_statement`；`:1537-1539` `init_profiling()`；`:1541-1545` `total_start`；`:1547-1555` 调 `execute_staged(database, sql, params, profiling, profiling || statement_scope.is_some(), total_start)`；`:1561-1574` 按会话 Detail 渲染摘要并在非空时 `eprintln!`。
- `:1590-1764` `execute_staged(database, sql, params, profiling: bool, stage_timers: bool, total_start: Option<Instant>)`：
  - `cache_hit_check`（`:1599-1621`）：`stage_timers` 为真才取起点；`record_time` 在 `:1614`；`record_stage` 只在缓存命中时（`:1619`）。
  - 缓存命中路径：`:1634` `execute_stage(database, plan, profiling)`，`:1639-1641` `print_timings(start.elapsed())`。
  - parse：`record_time` 在 `:1661-1663`。`:1718` `plan_stage(database, sql, stmt, profiling)`。plan：`record_time` 在 `:1721-1723`。
  - `:1751` `execute_stage(database, plan, profiling)`；execute 的 `record_time` 在 `:1754-1756`；`:1761-1763` `print_timings(start.elapsed())`。
- `:1348` `plan_stage(database, sql, stmt, false)` 是 `execute_in_tx_with_params` 里的既有调用，随签名去掉实参即可。
- 提到旧开关的注释：`:125-127`、`:203-204`、`:264`、`:274`、`:494-495`、`:1534`、`:1581-1589`。

**其他源文件**

- `src/executor/index_scan.rs`：`:6` 导入 `use crate::profiling::{is_profiling_enabled, record_time};`；`:70-83` 在 `IndexScanExecutor::next` 里按开关取起点、`record_time("index_manager_search", …)` 并 `record_stage(Module::Index, "index_manager_search", …)`；`:10` `use std::time::Instant;` 删除后不再使用。
- `src/executor/index_scan_all.rs`：`:6` 同样的导入；`:87-100` 在 `IndexScanAllExecutor::next` 的首次初始化里，阶段名是 `index_manager_search_all`。文件里没有 `Instant` 导入。
- `src/database.rs:1309`：`crate::pipeline::execute_stage(&self.db, plan, crate::profiling::is_profiling_enabled())`。
- `src/cli/mod.rs`：`:18` 导入四个符号；`run_sql` 的 `:1024-1028` 取开关并给整段解析计时；`:1142-1177` 是开关为真的分支（`with_profiling_scope`、三次 `record_time`、`print_timings(parse_elapsed + wall_elapsed)`）；`:1178-1201` 是关闭分支，向 `plan_stage_routed`、`execute_stage_routed` 传 `false`。`:33` `use std::time::{Duration, Instant};` 里 `Instant` 只被这些行使用，删除后只剩 `Duration`。
- `src/diagnostics.rs:665`：注释写「`profiling.rs` 的 `PROFILING_DATA` 同款机制」。

**测试与基准**

- `tests/cli_main_profiling_test.rs`（331 行，`#![cfg(feature = "cli")]`，10 个用例）全部在 `RTSQL_PROFILING=1` 下观察主命令的 stderr。断言「表存在」的 6 个：`main_command_pk_scan_returns_row_and_legacy_table`、`main_command_secondary_scan_returns_row_and_legacy_table`、`main_command_count_without_index_lookup_prints_legacy_table`、`main_command_duplicate_key_keeps_error_and_prints_table`、`main_command_transaction_pk_scan_prints_one_table`、`main_command_two_statements_keep_separate_tables`。其余 4 个本来就断言「表不存在」或针对未设置变量的形态：`main_command_without_profiling_omits_legacy_table`、`main_command_parse_error_omits_legacy_table`、`main_command_missing_table_omits_legacy_table`、`main_command_attach_only_omits_legacy_table`。辅助函数 `count_marker` 与 `tables_in_order` 只服务于「表存在」的断言。
- `tests/diagnostics_statement_test.rs`（881 行）的三个 `legacy_*` 用例在 `:469-700`：`legacy_profiling_table_follows_env_var`（import：设置变量时断言 `parse`、`plan`、`execute`、`Total` 出现且没有 `diagnostics ` 输出；未设置时无表）、`legacy_table_absent_before_execute_stage`（成功导入断言表存在；重复列名的自动建表失败断言无表、exit 3、文案含 `duplicate column name`）、`legacy_table_present_on_execute_stage_failure`（重复键的导入断言表存在）。文件里其余用例经 `Database::execute_sql` 断言统一诊断的阶段集合，依赖 `record_stage` 的调用保持不变，例如 `insert_records_pipeline_submetrics`、`cache_hit_skips_parse_and_plan`、`primary_key_lookup_records_index_search`、`secondary_index_lookup_records_search_all`。
- `tests/ms53_allocator_measure.rs`：`:9` `use rtsql::profiling::is_profiling_enabled;`，`:95` `assert!(!is_profiling_enabled());`，`:117` `plan_stage(&db, SELECT_SQL, stmt, false)`，`:124` `execute_stage(&db, plan, false)`。
- 只因签名受影响的测试文件（调用点全部传 `false`）：`cross_db_dml_test`（4 处）、`insert_select_test`（2 处）、`nested_loop_join_test`、`outer_join_test`、`pushdown_test`、`keyless_eq_routing_test`、`table_statistics_test`（各 1 处），以及上面提到的 `ms53_allocator_measure`（2 处）。基准 `benches/pipeline_stages_bench.rs` 的 `:47`、`:68`、`:76`。没有任何测试或基准传 `true`。
- 不调用这些函数、因而不受签名影响的文件：`diagnostics_statement_test`、`diagnostics_wait_test`、`data_page_bounded_read_test`、`cli_main_profiling_test`。它们出现在关键词检索里，是因为用例名或注释里带有 `plan_stage`、`RTSQL_PROFILING` 等字样。

- Code and Critical Path:

库入口 `Database::execute_sql` → `pipeline::execute` → `execute_with_params` → `execute_inner` → `execute_staged` → `plan_stage` / `execute_stage`。统一诊断的采集不经过 `profiling.rs`：阶段计时由任务内的 `with_statement_stages` 绑定驱动，各测量点用 `stage_instant()` 取起点、`record_stage` / `open_stage` / `close_stage` 上报。旧开关只是在这条路径上多了一条 `record_time` 分支和两处 `print_timings`。删掉旧开关后，测量点在采集打开时仍然照常计时与上报；采集关闭时 `stage_instant()` 返回 `None`，测量整段跳过。

命令行的 one-shot 路径不经过 `execute_inner`：`run_sql` 直接调 `plan_stage_routed` 与 `execute_stage_routed`，旧表是它唯一的性能观察出口，本任务删除后它没有替代出口（`proposal.md` A13）。

**Implementation Guidance**

- 顺序：先改测试断言并观察 RED，再改产品代码。产品代码改完后，其余调用点以编译错误为清单逐个消除；`cargo clippy --all-targets` 会把 tests 与 benches 全部类型检查一遍，作为调用点清单闭合的依据。
- 删除后的形态：
  - `execute_with_params` 只剩「采集打开就 `with_statement_stages`，否则直接 `execute_inner`」。
  - `execute_inner` 里 `stage_timers` 只看 `statement_scope.is_some()`；`execute_staged` 少 `profiling` 与 `total_start` 两个形参。`cache_hit_check` 仍只在命中时 `record_stage`，未命中时不再需要测量。
  - `submetric_start()` 等价于 `stage_instant()`，`record_measured_submetric` 只剩 `record_stage`。这两个私有函数是保留还是就地展开由 Act 决定，调用点的数量与位置不变。
  - 两个索引扫描执行器：起点只取 `stage_instant()`，有值时 `record_stage`。
- 测试改名以反映新断言（例如 `…_ignores_profiling_env`），用例的输入与「结果、退出码、错误文案」断言保持；只翻转「表存在」的断言，不删除用例。
- 修改过的文件里基线已有的格式差异保持不动，不对整个文件跑格式化。新写的行按 rustfmt 风格手写，使该文件的差异位置数不增加。基点上已有的 4 条 clippy 诊断也不要顺手修掉，它们不在本任务范围内。

**Task Definitions**

### T1: 旧三段表退出

- Requirement/Scenario: R12 / S20
- Depends on: None
- Targets: `src/profiling.rs`、`src/lib.rs`、`src/pipeline.rs`、`src/executor/index_scan.rs`、`src/executor/index_scan_all.rs`、`src/database.rs`、`src/cli/mod.rs::run_sql`、`src/diagnostics.rs`（仅 `:665` 的注释）、`tests/cli_main_profiling_test.rs`、`tests/diagnostics_statement_test.rs`、`tests/ms53_allocator_measure.rs`、其余 7 个签名受影响的测试文件、`benches/pipeline_stages_bench.rs`
- Current behavior: `RTSQL_PROFILING` 已设置时，one-shot 主命令（进入执行阶段后，成功与失败都输出）与 import（经 `execute_inner`）向 stderr 输出 parse / plan / execute 三段计时表。
- Required behavior: 任何入口在设置该变量时都不输出这张表，也不输出替代提示；stdout、退出码与错误文案与未设置时相同。`rtsql::profiling` 模块、`RTSQL_PROFILING` 的读取与 `profiling: bool` 形参从源码中消失。采集打开时统一诊断的阶段集合与渲染不变。
- Preserve:
  - 未设置变量时，one-shot 主命令、import 与库入口的 stdout、stderr、退出码逐字节不变。
  - `parse_stage`、`classify_*`、错误分类漏斗与 SQLSTATE 映射不变。
  - 采集打开时 `Summary.stages` 的阶段集合、嵌套关系与「未命中时 `cache_hit_check` 不作为诊断阶段」的现状不变。
  - 采集全关时语句路径零诊断成本。
  - 不新增任何 stderr 直写出口（M22）；`execute_inner` 现有的摘要出口保持原样，本任务不重构它。
- Forbidden: 会话相关代码；替代的 one-shot 或 import 诊断开关；`src/cli/lifecycle.rs`；`diagnostics::render` 与配置类型；改动上述 10 个测试文件之外的测试断言；用 `#[allow]` 压掉删除后产生的告警（无用的导入与函数要删除）。
- First test: `tests/cli_main_profiling_test.rs`。把 6 个「表存在」用例的断言改为 `assert_omits(&out.stderr, "Time (µs)")`，保留结果、退出码与错误文案的断言。命令 `cargo test -j 2 --test cli_main_profiling_test -- --test-threads=1`。预期 RED：这 6 个用例失败，失败信息里 stderr 含 `Time (µs)`；另外 4 个通过。
- GREEN condition: 同一命令 10 passed / 0 failed。`tests/diagnostics_statement_test.rs` 的三个 `legacy_*` 用例翻转后与文件其余用例一起通过。
- Verification: 见下方 Verification。
- Stop when: 删除后某个统一诊断用例显示阶段集合发生了旧表以外的变化；one-shot 的某条输出或文案与基线不同；发现任何调用点传 `true` 或依赖旧表的时序副作用；需要改动 Targets 之外的产品文件。

**Invariants**

- 公共函数 `plan_stage`、`plan_stage_uncached`、`plan_stage_routed`、`execute_stage`、`execute_stage_routed` 少一个形参，除此之外签名不变。`execute_stage_in_tx` 与 `execute_stage_in_tx_routed` 本来就没有这个形参。
- `src/` 内不再出现 `RTSQL_PROFILING`、`profiling::`、`is_profiling_enabled`、`record_time`、`print_timings`、`with_profiling_scope`、`PROFILING_DATA`。
- 测试代码里保留 `RTSQL_PROFILING` 字样是必要的：用例靠设置它来证明它已被忽略。
- M13、M15 与周围注释风格不变。

**Acceptance**

1. S20 主命令：`RTSQL_PROFILING=1` 下，主键扫描、二级索引扫描、COUNT、事务内扫描、重复键失败、两条语句这 6 种输入的 stdout、stderr、退出码与未设置时相同，stderr 没有 `Time (µs)`。映射 R12、T1、`tests/cli_main_profiling_test.rs`。
2. S20 import：设置变量时，成功导入、执行阶段之前的规划失败、执行阶段内的重复键失败三个出口都没有表，退出码与错误文案不变；默认配置下仍没有 `diagnostics ` 输出。映射 R12、T1、`tests/diagnostics_statement_test.rs::legacy_*`。
3. S20 边界：未设置变量时输出逐字节不变。映射 R12、T1，由同一组用例的未设置分支与 `cli_test`、`import_input_surface_test` 承担。
4. 统一诊断的阶段采集不变。映射 R12、T1，由 `diagnostics_statement_test`、`diagnostics_wait_test`、`diagnostics_facade_test`、`diagnostics_comparison_test` 承担。
5. 源码里旧出口的符号清零，tests 与 benches 全部编译通过。

**Verification**

全部命令串行执行，同一条命令带 `-- --test-threads=1`。

| 目的 | 命令 | 通过条件 |
|---|---|---|
| 先行测试 RED | `cargo test -j 2 --test cli_main_profiling_test -- --test-threads=1` | 改断言后 6 failed / 4 passed，失败信息含 `Time (µs)` |
| 库单元测试 | `cargo test -j 2 --lib --bins -- --test-threads=1` | 退出码 0，failed 0（基线 486 passed / 1 ignored） |
| 被改断言与诊断 | `cargo test -j 2 --test cli_main_profiling_test --test diagnostics_statement_test --test ms53_allocator_measure --test diagnostics_wait_test --test diagnostics_facade_test --test diagnostics_comparison_test -- --test-threads=1` | 退出码 0，各目标 failed 0 |
| 签名受影响的其余目标 | `cargo test -j 2 --test cross_db_dml_test --test insert_select_test --test nested_loop_join_test --test pushdown_test --test outer_join_test --test keyless_eq_routing_test --test table_statistics_test -- --test-threads=1` | 退出码 0，各目标 failed 0 |
| one-shot 真实入口 | `cargo test -j 2 --test cli_test --test attach_session_test --test tx_statement_test --test import_input_surface_test --test busy_timeout_test --test readonly_session_test -- --test-threads=1` | 退出码 0，各目标 failed 0；`cli_test` 仍为 2 ignored |
| 调用点闭合 | `cargo clippy -j 2 --offline --locked --all-targets --message-format=short` | 退出码 0，即全部 tests 与 benches 类型检查通过。命令不带 `-D warnings`：带的形式在基点上就是红的 |
| clippy 不新增 | 上一条命令的输出接 `grep -E '^(src\|tests\|benches)/'` | `src/pipeline.rs` 仍为 1 条、`src/diagnostics.rs` 仍为 3 条，诊断文本与 Starting point 的基线相同；其余所涉文件 0 条 |
| 格式不新增 | `rustfmt --check --edition 2021 <所涉文件，逐个>` | 各文件的 `Diff in` 位置数不多于 Starting point 的基线 |
| 残留检查 | `grep -rn 'RTSQL_PROFILING\|profiling::\|is_profiling_enabled\|record_time\|print_timings\|with_profiling_scope\|PROFILING_DATA' src` | 无输出 |

本 Cycle 没有新增文件，`design.md` D14 里针对新增文件的两条门不适用。

`clippy --all-targets` 把全部 tests 与 benches 做一次类型检查，作为「调用点清单已闭合」的直接证据，不另跑 `cargo check --benches`。

**Gate 2 Readiness**

PASS（2026-11-28）。除一项已被接受的 SKIPPED 外审查项全部通过，没有 BLOCKED。用户已于 2026-11-28 批准计划。

- SKIPPED: 仓库级的 `cargo fmt --check` 与 deny clippy。证据：两条命令在基点上的退出码分别是 1 和 101（见 Starting point）。由 `design.md` D14 的可归因质量门替代。用户在批准计划时明确接受了这一项（2026-11-28，裁定「可归因质量门」）。

**Risks and Notes**

- 留给 Act 的非实质选择：翻转后的用例名；`submetric_start` 与 `record_measured_submetric` 保留或展开；被改注释的措辞。
- `tests/cli_test.rs` 单批约 136 秒，Iteration 内不要在每个步骤上重跑。
- 上述 10 个测试文件之外的测试断言不改。若编译错误指向清单之外的文件，说明调查清单有误，停止并回报。
- clippy 的全部目标检查与 `rustfmt --check` 都会带出基点上既有的诊断与差异，它们不是本次改动引入的；只比较所涉文件的条数与诊断文本是否多于基线。

## Act Response

- Status: <reported | blocked>

### 实际改动

<实际完成内容；含修改的文件、符号和作用>

### 与计划的偏差

<偏差、原因和影响；没有则整节省略>

### 阻塞交接

<正常完成整节省略；blocked 时填写：>

- Discovered at: <task / repair item / step / Gate>
- Expected vs Actual: <Plan 预期与实际情况>
- Impact: <为何不能按当前 Cycle 继续>
- Remaining work: <已完成与未开始任务、工作区状态一行>
- Resume condition: <当前 Cycle 可恢复的条件；需 Review 时说明>

### 阻塞恢复

<常规出路是 Plan Review（rework/replan）。仅当用户直接给出事实、办法或接受风险并明确要求继续当前 Cycle 时追加：记录用户指令、恢复点和需重跑的验证；保留原阻塞交接>

### 自检

<自检发现、已修复内容和遗留 Minor 问题；没有发现则整节省略>

### 验证

<命令或操作、实际结果、支持的 Acceptance 和结论；沿用既有结论时注明来源>

### Persisted Evidence

<默认整节省略；设为 required 时写 `../../evidence/000-initial/000-initial/README.md` 及所列文件>

### Experience Candidates

<没有候选时整节省略，不写 None；有候选时记录类型、主题、证据和满足产物门槛的原因>

### 未解决问题

<未解决问题；没有则整节省略>

## Plan Review

- Review Result: pending

**Findings**

<基于代码、diff 和验证证据的发现；区分阻塞 Acceptance 与非阻塞 Minor finding，偏差原因（Plan 遗漏、Plan 错误、Act 偏离、现状变化或新证据）并入本节>

**Acceptance Gaps**

<未满足的既有 Acceptance 及证据；没有则整节删除，不写"无">

**Evidence**

<文件、符号、命令和输出；沿用 Act Response 未失效结论时注明来源>

**Follow-up Decision**

<为何接受、为何留在当前 Cycle 修复、为何创建 rework Cycle，或为何必须重新规划>

**Iteration Plan Update**

<仅 `replan-required` 填写目标、范围、依赖、验证方式或验收边界变化；没有则整节省略>

**Next Cycle**

<`rework-required` 或 `replan-required` 创建的同一 Iteration 后继 Cycle；当前 Cycle 修复或没有后继时写 None>

**Next Iteration**

<仅在当前 Iteration 被接受后记录下一逻辑 Iteration 路径；没有则写 None>
