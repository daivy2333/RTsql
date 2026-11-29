# Simple 路径 Decimal/Blob/Date/Timestamp 经字符串往返后 RowDescription 样本 OID 退化为 25

- Status: closed
- Filed: 2026-11-29
- Source: MS59 Iteration 001 计划交付与 Plan Review（ISS45 修复 Cycle 报告的范围外实质缺陷候选；Review 确认无新证据）
- Environment: 主仓库 master @ ca50e82（Rust，`src/network/pg_protocol.rs` / `src/network/pg_messages.rs`）

## 缺陷描述

同一往返链（`to_response`（`src/network/protocol.rs`）→ `value_to_json`（`src/result.rs`）→ `PgProtocol::write_response`（`src/network/pg_protocol.rs`）→ `json_to_value`（`src/network/pg_protocol.rs:232`））：Decimal/Blob/Date/Timestamp 值被 `value_to_json` 渲染为 JSON 字符串，`json_to_value` 的 String 臂（`src/network/pg_protocol.rs:242`）原样转回 `Value::String`——类型信息丢失。Simple 路径 RowDescription 的列类型 OID 由首行样本值的运行时类型推导（`src/network/pg_messages.rs::row_description`），String 样本映射为 OID 25（TEXT）。

- 预期：Decimal/Blob/Date/Timestamp 列的 RowDescription 样本 OID 反映真实列类型（NUMERIC/BYTEA/DATE/TIMESTAMP）。
- 实际：这些列经字符串往返后样本 OID 退化为 25（TEXT），驱动按 TEXT 解析。
- 位置：`src/network/pg_protocol.rs::json_to_value` String 臂（:242）与 `src/network/pg_messages.rs::row_description` 样本 OID 推导。

实质缺陷：接口语义（列类型元数据失真）。

## 影响

当前与潜在：经 PG 协议 Simple Query 查询 Decimal/Blob/Date/Timestamp 列时，列类型元数据失真，驱动按 TEXT 解析这些列；依赖列类型 OID 做解析或转换的客户端行为错误或退化。

## 事件记录

None——MS59 实施期间由 plan 在调查中报告（design.md D16、Iteration 001 计划交付），Iteration 001 Plan Review 确认维持只报告不登记状态且无新证据；缺陷未实际引发故障。

2026-11-29 修复收尾：change `ms60-cross-file-commit` Iteration 000 rework T2-R1 交付修复——MS59 describe 链侧信道（`SqlHandler::execute_for_pg` + `write_response_with_columns`，`src/network/pg_protocol.rs:262`）以声明列类型装配 Simple 路径 RowDescription；验证入口 `tests/pg_extended_test.rs::simple_query_row_description_uses_declared_types_over_tcp`（真实 TCP，RED：Case A OID 25、Case B (0,0) → GREEN 10/0，声明 OID 1700/17/1082/1114 取得）。缺陷始终未有运行故障爆发。

## 处置

scheduled → MS60：将由 MS60 change 增补 Iteration 承载修复（用户 2026-11-29 指令 + M23 常设规则；MS59 change 已收尾归档，承载点为下一 change，change 名以实际建立为准）。登记时未随 ISS45 修复一并处理：Iteration 001 的 Forbidden 明确「ISS45 之外的往返缺陷修复（Decimal/Blob/Date 样本 OID 退化）不触碰」。

2026-11-29 关闭（用户 goal 指令，autopilot 派发 experience-recorder 执行）：修复由 change `ms60-cross-file-commit` 交付并收尾——rework Cycle Review Result accepted（`cce1530`，Iteration 000 终态 T1+T2 覆盖全部 Task Definition），MS60 Status: completed（2026-11-29），change 已归档，全文在合并提交 `7dbb444` 第二父血统（`7dbb444^2^` = `7027bb4`）。处置指针：fixed → ms60-cross-file-commit。

## 证据

- MS59 change `design.md` D16 与 Iteration 001 `iterations/001-iss45-simple-bool-fix/000-initial.md`（Act Response「相邻缺陷维持现状」、Plan Review 结论）——change 已归档，全文在合并提交 `499b293` 第二父血统：`git show 499b293^2^:.agents/changes/ms59-network-service-session/design.md`。
- 代码现场：master @ ca50e82 `src/network/pg_protocol.rs:232–247`（String 臂 :242）；样本 OID 推导 `src/network/pg_messages.rs::row_description`（Plan Review 核实：Bool 样本 OID 16 / size 1 于 :102/:116，Null 样本 OID 0 / size 0 于 :103/:117）。
- 同链缺陷：ISS45（Bool → NULL，已修复）、ISS46（Number 臂 Float 截断，待修）。
