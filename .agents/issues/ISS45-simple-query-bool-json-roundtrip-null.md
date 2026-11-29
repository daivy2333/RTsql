# Simple Query 路径 Bool 值经 JSON 往返丢失为 NULL

- Status: closed
- Filed: 2026-11-28
- Source: change `ms59-network-service-session` 计划调查（design.md 背景、D12 与 iterations/000-initial/000-initial.md 的代码调查记录，2026-11-28）。本次登记沿用该调查，没有新跑测试。
- Environment: Linux x86_64（WSL2），master revision `8dd3bb0`；调查现场为 change 分支 `changes/ms59-network-service-session`。

## 缺陷描述

经 PG 协议 Simple Query 查询 Bool 列，行值应返回 Bool（data_row 文本 `t`/`f`）。实际 Bool 在 Simple 响应装配的 JSON 往返中丢失为 NULL：`to_response`（`src/network/protocol.rs`）把 `SqlOutcome::Rows` 逐值经 `value_to_json` 转成 JSON（Bool → `true`），`PgProtocol` 写响应时再由 `json_to_value`（`src/network/pg_protocol.rs`）转回 `Value`，Bool 不在其识别臂内，落入 `_ => Value::Null` 类型回退臂。

位置：`src/network/protocol.rs::to_response` 与 `src/network/pg_protocol.rs::json_to_value`（`_` 回退臂）。缺陷在 Simple Query 路径；change `ms59-network-service-session` 正在实施的 Extended Query 路径用原生 `Value` 直出、不经此往返，与该缺陷隔离。

## 影响

当前：Bool 列经 PG Simple Query 协议读取一律得 NULL——静默数据失真，Bool 列经 PG 协议不可用；这是计划调查确认的功能语义缺陷，尚无运行故障爆发。潜在：依赖 Bool 列的 PG 客户端持续读到 NULL 且无任何错误信号。

## 事件记录

None。缺陷由计划调查经代码检查发现，尚无运行故障现场。

2026-11-29 修复收尾：change `ms59-network-service-session` Iteration 001 交付修复（`src/network/pg_protocol.rs::json_to_value` 新增 Bool 识别臂；验证入口为 S20 真实 TCP 验收 `tests/pg_extended_test.rs::simple_query_bool_column_returns_t_f_over_tcp`，BOOL 表 TRUE/FALSE/NULL 读回 t/f/NULL）。缺陷始终未有运行故障爆发。

## 处置

2026-11-28 用户指令：并入活跃 change `ms59-network-service-session` 增补 Iteration 修复（同域缺陷并入活跃 change）。Issue 保持 open；修复完成且 change 收尾后另行关闭，届时处置指针改 `fixed → change ms59-network-service-session`。

2026-11-29 关闭（用户 goal 指令，autopilot 派发 experience-recorder 执行）：修复由 change `ms59-network-service-session` 交付并收尾——Iteration 001 Review Result accepted（`1a201aa`），MS59 Status: completed（2026-11-29），change 已归档，全文在合并提交 `499b293` 第二父血统（`499b293^2^` = `07d1445`）。处置指针：fixed → ms59-network-service-session。

## 证据

- `.agents/changes/ms59-network-service-session/design.md` 背景（to_response → value_to_json → json_to_value 往返丢 Bool 的调查记录）与 D12（Extended 路径原生 `Value` 直出、与 Simple 既有缺陷隔离的决定）；change 收尾后该目录退出主分支，正文经 merge 提交第二父取回。
- `.agents/changes/ms59-network-service-session/iterations/000-initial/000-initial.md` 的代码调查段（`to_response` 逐值 `value_to_json`，Bool → json `true` → `json_to_value` `_` 回退臂丢成 Null）。
- `src/network/protocol.rs`（`to_response`）、`src/network/pg_protocol.rs`（`json_to_value`）。
- revision `8dd3bb0`。本次没有新跑测试。
