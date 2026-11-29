# PG Simple 路径非整型 Float 经 JSON 往返截断为 Int

- Status: closed
- Filed: 2026-11-29
- Source: MS59 Iteration 001 计划交付与 Plan Review（ISS45 修复 Cycle 报告的范围外实质缺陷候选；Review 确认无新证据）
- Environment: 主仓库 master @ ca50e82（Rust，`src/network/pg_protocol.rs`）

## 缺陷描述

PG Simple Query 路径的行值装配经两跳 JSON 转换：`to_response`（`src/network/protocol.rs`）逐值 `value_to_json`（`src/result.rs`）→ `PgProtocol::write_response`（`src/network/pg_protocol.rs`）经 `json_to_value`（`src/network/pg_protocol.rs:232`）转回 `Value` 再渲染。

指控：`json_to_value` 的 Number 臂（`src/network/pg_protocol.rs:234–241`）只识别整型（`as_i64`），非整型 Float 命中 `:239` 回退臂 `Value::Int(n.as_f64().unwrap_or(0.0) as i64)`，小数部分被截断。

- 预期：Float 1.5 经 Simple Query 读回 1.5，往返保真。
- 实际：Float 1.5 → JSON number 1.5 → Number 臂 → `Value::Int(1)` → 渲染为 "1"，静默丢失小数。
- 位置：`src/network/pg_protocol.rs::json_to_value` Number 臂（截断点 :239）。

经 PG 协议 Simple Query 查询 FLOAT 列返回错误值。实质缺陷：功能语义（静默数据失真）。

## 影响

当前：FLOAT 列经 PG 协议 Simple Query 读回截断后的整数值，静默数据失真，客户端无从察觉。潜在：任何依赖 Simple Query 读取 FLOAT 列的驱动或客户端拿到错误数据。

## 事件记录

None——MS59 实施期间由 plan 在调查中报告（design.md D16、Iteration 001 计划交付），Iteration 001 Plan Review 确认维持只报告不登记状态且无新证据；缺陷未实际引发故障。

2026-11-29 修复收尾：change `ms60-cross-file-commit` Iteration 000 T1 交付修复——`json_to_value` Number 臂非整型产出 `Value::Float`（`src/network/pg_protocol.rs:243`），FLOAT 列经 Simple Query 往返保真；验证入口 `tests/pg_extended_test.rs::simple_query_float_column_roundtrips_over_tcp`（真实 TCP，先行测试 RED：DataRow `1` ≠ `1.5`、OID 23 ≠ 701 → GREEN）。缺陷始终未有运行故障爆发。

## 处置

scheduled → MS60：将由 MS60 change 增补 Iteration 承载修复（用户 2026-11-29 指令 + M23 常设规则；MS59 change 已收尾归档，承载点为下一 change，change 名以实际建立为准）。登记时未随 ISS45 修复一并处理：Iteration 001 的 Forbidden 明确「ISS45 之外的往返缺陷修复（Float 截断）不触碰」。

2026-11-29 关闭（用户 goal 指令，autopilot 派发 experience-recorder 执行）：修复由 change `ms60-cross-file-commit` 交付并收尾——act `4a355b3`（T1 RED→GREEN），Iteration 000 经 rework Cycle 完成、Review Result accepted（`cce1530`，T1+T2 覆盖全部 Task Definition），MS60 Status: completed（2026-11-29），change 已归档，全文在合并提交 `7dbb444` 第二父血统（`7dbb444^2^` = `7027bb4`）。处置指针：fixed → ms60-cross-file-commit。

## 证据

- MS59 change `design.md` D16 与 Iteration 001 `iterations/001-iss45-simple-bool-fix/000-initial.md`（Plan Context Forbidden/Preserve、Act Response「相邻缺陷维持现状」、Plan Review 结论）——change 已归档，全文在合并提交 `499b293` 第二父血统：`git show 499b293^2^:.agents/changes/ms59-network-service-session/design.md`。
- 代码现场：master @ ca50e82 `src/network/pg_protocol.rs:232–247`（Number 臂 :234–241，截断点 :239）；数据流上游 `src/network/protocol.rs::to_response`、`src/result.rs::value_to_json`。
- 同链缺陷：ISS45（Bool → NULL）已于 ms59 Iteration 001 修复（`json_to_value` :243 Bool 臂）；ISS46 为同一函数相邻未修缺陷（ISS47 同链）。
