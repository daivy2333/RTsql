# 任务与 Iteration Plan（草稿）

- 状态：草稿。实现调查完成前不闭合，Gate 2 未通过，不得作为执行依据。
- 需求与场景：`proposal.md`。

## Requirement 清单

R1–R13 见 `proposal.md` 的需求表。

## 任务（草稿，实现调查后细化为 Task Definition）

- T1 去掉旧三段表及其代码。
- T2 会话入口与打开。
- T3 输入、语句终止与提示符。
- T4 逐条执行器提取与会话状态保持。
- T5 出错策略与收尾。
- T6 信号。
- T7 元命令：`.quit`、`.help`、`.mode`、`.tables`、`.schema`、`.databases`。
- T8 诊断元命令 `.timer`。
- T9 卸下附加库 `.detach`。
- T10 用户文档与 `--help`。

## Iteration Plan（草稿）

### Iteration 000: 旧三段表退出

- Tasks: T1
- Depends on: None
- Stable result: 待调查后写明
- Verification boundary: 待调查后写明
- Diagnostic boundary: 待调查后写明
- Non-goals: 待调查后写明

### Iteration 001: 会话入口与语句循环

- Tasks: T2, T3, T4, T5, T6
- Depends on: Iteration 000
- Stable result: 待调查后写明
- Verification boundary: 待调查后写明
- Diagnostic boundary: 待调查后写明
- Non-goals: 待调查后写明

### Iteration 002: 元命令、诊断出口、卸下附加库与文档

- Tasks: T7, T8, T9, T10
- Depends on: Iteration 001
- Stable result: 待调查后写明
- Verification boundary: 待调查后写明
- Diagnostic boundary: 待调查后写明
- Non-goals: 待调查后写明

## Requirements Traceability Matrix

待实现调查后填写。
