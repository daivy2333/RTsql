# 设计（草稿）

- 状态：草稿。实现调查完成前不闭合，Gate 2 未通过，不得作为执行依据。
- 需求与场景：`proposal.md`。

## 背景（已核对的事实，2026-11-28，`master` @ `6c83ac7`）

- `rtsql <db>` 不带 SQL 现在返回用法错误 exit 2（`src/cli/mod.rs:636-644`），该形态不解析口令（`src/cli/mod.rs:375`）。
- one-shot 的语句循环在 `src/cli/mod.rs::run_sql`：整段解析后逐条分派 ATTACH、事务语句、普通语句；任何失败都回滚会话事务并 fail-fast；收尾回滚未提交事务并提示。
- 附加库注册表 `AttachSession` 由 `execute_command_inner_mode` 持有，退出时统一关闭（`close_attached_databases`）。
- 统一诊断在 `src/pipeline.rs::execute_inner` 里开语句作用域并按会话 Detail 向 stderr 渲染摘要（`src/pipeline.rs:1535-1574`）。one-shot 走 `plan_stage_routed` + `execute_stage_routed`，没有接语句作用域。
- 旧三段表的触点：`src/profiling.rs`；`src/pipeline.rs` 的 `execute_with_params`、`plan_stage_impl`、`execute_inner`、`execute_staged`；`src/executor/index_scan.rs`、`src/executor/index_scan_all.rs`；`src/database.rs:1309`；`src/cli/mod.rs::run_sql`。只为它存在的 `profiling: bool` 公共形参在 `plan_stage`、`plan_stage_uncached`、`plan_stage_routed`、`execute_stage`、`execute_stage_routed`、`execute_stage_in_tx`、`execute_stage_in_tx_routed` 上，tests 约 18 处、benches 5 处调用全部传 `false`。
- 没有 SQL 层的 DETACH 语句；`tests/` 没有伪终端夹具。

## 目标与非目标

见 `proposal.md` 的需求表和「明确不做」。

## 决定（待实现调查闭合）

以下方向已由需求确定，具体符号、接口和调用链在实现调查后写入。

- D1 会话核心与终端分离：会话循环通过输入源、输出汇、是否交互和信号源四个接缝工作；管道 stdin、单元测试的脚本化输入输出共用同一个循环。
- D2 输入读取：独占 stdin 的阻塞读线程经通道送出行与 EOF，信号到达不打断读。
- D3 语句终止：用 sqlparser 的分词器找引号和注释之外的第一个 `;`。
- D4 逐条执行器：从 `run_sql` 提取单条语句的执行与渲染，one-shot 与会话共用；one-shot 的输出与错误文案逐字节不变。
- D5 诊断出口：会话路径给语句绑定统一诊断的语句作用域，`.timer` 只切换主库的诊断配置，渲染沿用 `execute_inner` 的现有出口。
- D6 收尾：会话与 one-shot 共用附加库关闭、主库关闭和退出码映射的收尾函数。
- D7 卸下附加库：关闭附加库实例后从注册表移除。
- D8 旧出口：删除 `src/profiling.rs` 与 `profiling: bool` 形参，诊断阶段计时只由语句作用域驱动。

## 风险

待实现调查后补充。

## 回滚

本变更不改页格式、伴生文件格式、锁与恢复生命周期；回滚即还原代码。
