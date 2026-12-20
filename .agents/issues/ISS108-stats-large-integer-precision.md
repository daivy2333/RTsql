# stats 对超过 2^53 的整数的 min/max/分位数结果错误（as_f64 比较/取值丢失精度）

- Status: open
- Filed: 2026-12-20
- Source: 本轮 Lean 形式化验证的静态审查经动态复现确认的产物：change `2026-12-20-lean-formal-verification` 的 Iteration 017（M15）在比对 `Formal.Cli` 精确整数/百分位模型与 Rust 实现时发现，Plan 随后在真实 CLI 入口动态复现确认并记录为 Issue 候选（Cycle 017 的 Plan Context Investigation Facts M15 / Risks and Notes、Act Response「M15 Issue 候选」、design「M15 — 大整数统计精度」）；按 M23 由 experience-recorder 登记。
- Environment: Linux x86_64（WSL2）；Rust 2021 edition / Cargo；serde_json 1.0.149（`Cargo.lock:1232-1235`）；debug CLI（`target/debug/rtsql`）。动态复现使用 change 分支 `changes/2026-12-20-lean-formal-verification`（基点 `048fa4d`，产品代码与 master `a7a28bd` 相同，分支在该文件仅追加测试模块）；未在 master 上重跑复现。

## 缺陷描述

预期：INT 列的 min/max 比较与分位数取值/排序保持精确整数语义——整数按精确值比较，不因行首现顺序影响 min/max；单个 `9007199254740993`（2^53+1）的 p50/p90/p99 均输出 `9007199254740993`；两行 `[2^53+1, 2^53]` 的 min 为 `9007199254740992`；两行 `[2^53, 2^53+1]` 的 max 为 `9007199254740993`；分位数按精确值排序、取最近邻秩或双值平均，不先舍入到 f64。

实际：
- `column_min_max`（`src/cli/lifecycle.rs:1246-1291`）对 INT 列已用 `v.as_i64()` 保留精确整数，但随后用 `json_lt`/`json_gt`（`:1293-1318`）比较：两者都把 `serde_json::Number` 经 `as_f64().unwrap_or(f64::NAN)` 转成 f64 比较。`9007199254740993 as f64` 舍入为 `9007199254740992`，于是 `9007199254740992` 与 `9007199254740993` 比较既不小于也不大于；min/max 保留更早出现的值，结果依赖行序。
- `column_percentiles`（`:1322-1346`）对 Int/Float 列统一 `filter_map(|v| v.as_f64())` 收集为 `Vec<f64>` 后排序/取秩，再经 `json_number`（`:1227-1238`）把整数值 f64 转回 `i64` 输出；超过 2^53 的整数在此已丢失精度。
- 真实入口动态复现（Plan 阶段，真实 CLI；库在 `mktemp` 临时目录，`target/debug/rtsql` 为 `cargo build --bin rtsql` 产物）：
  - `target/debug/rtsql new <tmp>/big.db`；`target/debug/rtsql <tmp>/big.db "CREATE TABLE t (x INT)"`；`target/debug/rtsql <tmp>/big.db "INSERT INTO t VALUES (9007199254740993)"`；`target/debug/rtsql stats <tmp>/big.db t --format json` → 实际 `min=9007199254740993`、`max=9007199254740993`、`p50=p90=p99=9007199254740992`；预期分位数均为 `9007199254740993`。
  - 再 `INSERT INTO t VALUES (9007199254740992)`（行序 `[2^53+1, 2^53]`）后同一 `stats` 命令 → 实际 `min=9007199254740993`（预期 `9007199254740992`）、`max=9007199254740993`、`p50=p90=p99=9007199254740992`（未保持精确值；按最近邻秩 p90/p99 应命中 `9007199254740993`）。
  - 新建 `u(x INT)` 按 `[2^53, 2^53+1]` 插入后 `stats` → 实际 `min=9007199254740992`、`max=9007199254740992`（预期 `9007199254740993`）、`p50=p90=p99=9007199254740992`。
- 可达性：
  - CLI 与库入口：`src/main.rs:4-6` 调用库公开的 `rtsql::cli::run()`（`src/lib.rs:4` `pub mod cli`，默认 feature `cli`）；`src/cli/mod.rs:494-496` 的 `Command::Stats` 分派到 `src/cli/lifecycle.rs:1124` `stats` → `:1182-1224` `compute_stats_rows` → `:1204` `column_min_max` 与 `:1206` `column_percentiles`。SQL 写入 INT 列超过 2^53 的整数后执行 `rtsql stats <db> <table> --format json` 即触发。
  - 库 API 的会话表统计 `ANALYZE TABLE`（`Database::execute_sql` → `src/pipeline.rs:4245-4275 execute_analyze` → `src/table_stats.rs::summarize`）只返回 `name/row_count/null_count/ndv`，不经 `column_min_max`/`column_percentiles`，不受本缺陷影响；库侧的同一 stats 路径仅通过公开的 `rtsql::cli::run()` CLI 入口可达（`compute_stats_rows`/`column_min_max`/`column_percentiles` 为 `pub(super)`/私有）。
  - 同根共享调用（静态确认，未单独动态复现）：`profile` 子命令的 `compute_profile_rows`（`src/cli/lifecycle.rs:1478-1502`）在 `:1485` 调用同一 `column_min_max`，其 INT 列 min/max 同样受 f64 比较精度影响。
- 根因：Confirmed（源码 + 真实入口动态复现）。`src/cli/lifecycle.rs::json_lt`/`json_gt` 与 `column_percentiles` 对 `serde_json::Number` 使用 `as_f64()`；`Value::Int(n)` 经 `value_to_json`（`src/result.rs:82-84`）虽然以精确 `serde_json::Number` 保留 i64，但 `as_f64()` 把整数转成 IEEE-754 binary64（53 位有效数字，2^53 = 9007199254740992 以上的整数并非全部可表示，9007199254740993 在 round-to-nearest-even 下舍入为 9007199254740992），随后 `json_number` 又把整数值 f64 转回 i64 输出。

## 影响

用户可见的统计结果错误：`rtsql stats` 对超过 2^53 的 INT 列的 min/max 选错（结果依赖首现顺序：`[2^53+1, 2^53]` 报 min=2^53+1，`[2^53, 2^53+1]` 报 max=2^53），数值列分位数发生偏移（单个 2^53+1 的 p50/p90/p99 报 2^53）；`profile` 子命令的 min/max 共享 `column_min_max`，静态确认同样受影响。

既有断言与向量覆盖：现有 `stats` 向量（change 分支 `formal/vectors/ms83/cli_csv_stats.tsv` 中 `stats`/`minmax`/`pct` 用例）全部为小整数/小浮点（例如 1..5、10..50、-7/42、150..350）；Rust 对齐测试 `src/cli/lifecycle.rs:1782-1905`（change 分支）与 `tests/cli_test.rs:2874-3070` 的 stats 测试（`seed_stats_db` 仅 1..5 与 10..50）也只覆盖小整数，因此既有断言与向量未暴露本缺陷；change 分支 `formal/README.md` 假设 #14/#15 只记录已知实现偏差，不构成大整数保证。

## 事件记录

None。为本轮 Lean 形式化验证静态审查发现并由 Plan 在临时库真实 CLI 动态复现确认的缺陷，未引发已记录的用户故障或数据损坏；复现命令、输入与观察结果见「缺陷描述」与「证据」。

## 处置

同类排查：Not yet（登记时，按 Recorder 职责未自行排查；由后续修复 Iteration 按根因模式检索全部出现点，逐个标记已复现/待确认/不适用）。

承载位置与关闭：修复由 change `2026-12-20-lean-formal-verification` 的后续 Iteration 承载（依 M23：由 `plan` 在该 change 的 Iteration Map 追加新一轮 Iteration）；修复完成后由 Recorder 关闭本 Issue；处置指针：`fixed → change 2026-12-20-lean-formal-verification`。

修复方向：保持整数语义精确——INT 列 min/max 比较与分位数取值/排序不得经 f64 舍入丢失精度；不得以放宽为 f64 语义（如把大整数统计结果近似/截断为 f64 或删减精确性声明）了事。具体修复方案（含分位数平均值等表示）由 `plan` 依 M24 咨询相关只读专家后决定并记录入 change 产物；修复合入 master 前本 Issue 保持 `open`，合入后由 Recorder 关闭。

Runbook：本次不新建；若后续修复与该真实入口复现/验证流程形成可复用操作步骤，建议届时由 Recorder 按 Runbook 门槛评估建立。

## 证据

- 复现证据（change 分支 `changes/2026-12-20-lean-formal-verification`，HEAD `389b3dc`；工作树 `/home/daivy/projects/RTsql-changes/2026-12-20-lean-formal-verification`）：
  - `.agents/changes/2026-12-20-lean-formal-verification/iterations/017-minor-findings-cleanup/000-initial.md`：Plan Context `Investigation Facts` M15、`Risks and Notes`「M15 产品缺陷 Issue 候选」、Act Response「M15 已完成（Issue 候选，不改产品）」及「M15 Issue 候选（供 Recorder 登记与后续 Iteration 承载）」（含复现命令、三个案例实际/预期与根因）。
  - `.agents/changes/2026-12-20-lean-formal-verification/design.md`「M15 — 大整数统计精度（真实入口动态复现，已确认产品缺陷）」与 M24 专家咨询 M15 条。
  - `formal/README.md` 假设 #14/#15「已知实现偏差（Issue 候选，待 Recorder 登记，后续 Iteration 修复）」（Issue 编号分配后可替换指针）。
- 缺陷来源性质：本轮 Lean 形式化验证的静态审查产物——Iteration 017 M15 比对 Lean `Formal.Cli` 精确整数/百分位模型与 Rust 实现，发现 `json_lt`/`json_gt`/`column_percentiles` 经 f64 的实现偏差；随后 Plan 在真实 CLI 入口动态复现确认。
- Rust 源码位置（master `a7a28bd` 产品代码与 change 分支一致；change 分支 `src/cli/lifecycle.rs` 仅测试模块有增补）：`src/cli/lifecycle.rs:1124`（`stats`）、`:1182-1224`（`compute_stats_rows`）、`:1227-1238`（`json_number`）、`:1246-1291`（`column_min_max`，INT 分支 `:1257` 精确 `as_i64`，比较在 `:1272`/`:1282`）、`:1293-1305`（`json_lt`）、`:1307-1318`（`json_gt`）、`:1322-1346`（`column_percentiles`）、`:1478-1502`（`compute_profile_rows` 共享 `column_min_max`）；`src/cli/mod.rs:494-496`；`src/main.rs:4-6`；`src/lib.rs:4`；`src/result.rs:82-84`（`Value::Int` → 精确 `serde_json::Number`）。
- 精度边界依据：`Cargo.lock:1232-1235` 锁定 `serde_json 1.0.149`；`serde_json::Number::as_f64()` 将存储的 i64 转为 IEEE-754 binary64，binary64 有效数字 53 位，`2^53 = 9007199254740992`，`9007199254740993 = 2^53+1` 不可精确表示并在 round-to-nearest-even 下舍入为 `9007199254740992`；`column_percentiles` 在收集阶段（`:1325-1328`）即丢失精度，`json_number` 将整数值 f64 转回 i64（`:1231-1232`）使输出固化为错误整数。
- 既有覆盖与声明：change 分支 `formal/vectors/ms83/cli_csv_stats.tsv`（`stats`/`minmax`/`pct` 全部小整数/小浮点）、`src/cli/lifecycle.rs:1782-1905` 对齐测试（change 分支）、`tests/cli_test.rs:2874-3070`（`seed_stats_db` 仅 1..5 与 10..50）；change 分支 `formal/README.md` 假设 #14/#15 的已知实现偏差说明。
