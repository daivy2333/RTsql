# MS58 命令行长会话

- Status: completed（2026-11-28。change `ms58-cli-long-session` 已归档，全文在 git 历史中。Iteration 000、001 与 002 的 Review Result 均为 accepted。`rtsql <db>` 不带 SQL 参数进入交互会话：库句柄、事务状态和附加库注册在语句之间保持，TTY 提示符逐条执行、非 TTY 从标准输入读至 EOF 遇错即停，退出码与 one-shot 同义，未提交事务在退出时统一回滚。首批元命令 `.quit`、`.help`、`.mode`、`.tables`、`.schema`、`.databases`、`.timer`、`.detach`：`.mode` 改写会话渲染格式并传导到终态渲染，`.timer on|off` 输出语句阶段耗时，`.detach` 卸下附加库、别名可复用、显式事务进行中或别名未注册时拒绝。`RTSQL_PROFILING` 的旧三段计时表已移除，统一诊断是唯一性能观察出口。收尾验证按各 Iteration Plan 保持受影响回归（lib 与经二进制真实入口的分批测试、clippy、rustfmt、组合构建门 C2/C3），不跑全量：不改 SQL 语义、页格式与网络协议面，也不到发布或迁移门槛）
- Outcome: 命令行有一条进程内可持续的会话，库句柄、事务状态和附加库注册在语句之间保持，会话中可以卸下附加库并换挂。性能观察只保留统一诊断一个出口：`RTSQL_PROFILING` 的旧三段计时表去掉，命令行经会话内的诊断元命令查看阶段耗时。
- Rationale: 非交互面已经完整，交互式使用和教学没有入口。DETACH 登记时的触发条件就是 REPL 或 serve 落地，one-shot 形态下没有使用场景；附加库会话状态归入口层 CLI（project-model M21），卸下附加库是这条会话自己的能力。ISS44 的旧三段表在变量已设置时对每条经语句管道的语句都会打印，REPL 作为新入口必须定它在会话里的去留；单独关闭 ISS44 只改一处出口，不单独成阶段。三项都在 CLI 层，经同一个真实入口验收。
- Dependencies: None
- Scope: I067、I076、ISS44。会话入口与生命周期（打开、读取、执行、退出、信号）：`rtsql <db>` 不带 SQL 参数进入会话，stdin 不是终端时读到 EOF 退出且不输出提示符。多行语句输入与历史。元命令逐条独立验收，首批为 `.quit`、`.help`、`.mode`、`.tables`、`.schema`、`.databases` 和诊断元命令（打开性能统计并输出阶段耗时）。去掉 `RTSQL_PROFILING` 在主命令、import 和会话上的旧三段表，统一诊断成为唯一性能观察出口。卸下附加库采用 REPL 元命令：释放注册、句柄和锁，别名可复用，事务进行中和别名不存在时拒绝。执行后端复用 lib 和 CLI 已有的会话接线，不经网络。
- Non-goals: PG Extended Query 与 `rtsql serve`（I071，MS59）；跨文件一次提交（I098，MS60）；`.import` 与 `.dump` 元命令；one-shot 主命令的诊断开关；新的 SQL 语义；未设置 `RTSQL_PROFILING` 时 one-shot 主命令和子命令的行为；服务形态、认证与多用户。
- Stable result: 命令行有一条可持续的会话，附加库可在会话内挂卸换挂，性能观察只有统一诊断一个出口。网络会话和跨文件提交以这条会话的已验收行为作回归面。
- Related changes: ms58-cli-long-session（已完成收尾并归档，全文在 git 历史中）
- Consumes: I067、I076、ISS44
- Split signals: DETACH 或诊断出口收口与 REPL 会话不能用同一次会话验收判断时，各自拆为一个独立 change，不新编号。行编辑或历史层无法经现有测试入口验收时，该层单独拆为一个 change，会话语义先交付。关闭 ISS44 需要给 one-shot 主命令新增诊断开关时，退回范围审议。
