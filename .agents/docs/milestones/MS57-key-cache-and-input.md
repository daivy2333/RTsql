# MS57 加密库的密钥缓存与输入通道

- Status: completed（2026-11-25。change `ms57-key-cache-and-input` 已归档，全文在 git 历史中。Iteration 000、001 与 002 的 Review Result 均为 accepted。`--password-file` 可以打开加密库，优先级在 `--key` 与 `RTSQL_KEY` 之间。派生密钥在 900 秒内可免口令打开同一规范路径，`key set/remove/status` 管理该缓存。页加密格式不变。收尾验证按各 Iteration Plan 保持受影响回归，不跑全量：不改页格式、伴生文件格式、锁与恢复生命周期，也不到发布或迁移门槛）
- Outcome: 派生密钥可以在限期内免重复输入，并能查看、写入和删除。`--password-file` 与现有 `--key`、`RTSQL_KEY` 一样可以打开加密库。页加密格式不变。
- Rationale: 缓存、子命令和密码文件都落在同一次打开。子命令管理的是缓存中的派生密钥，密码文件是另一条输入；单独成里程碑就只剩一个通道。建议在 MS56 之后做，避免缓存里的派生密钥和伴生文件的密钥派生各定一次。
- Dependencies: None
- Scope: I054、I055、I056。派生密钥的限期缓存与过期重问，`key set/remove/status`，以及 `--password-file`。
- Non-goals: 密钥轮换、伴生文件加密、更换算法、加密性能基线。
- Stable result: 打开加密库除了每次输入密钥，还有一条受管理的密钥路径。
- Related changes: ms57-key-cache-and-input（已完成收尾并归档，全文在 git 历史中）
- Consumes: I054、I055、I056
- Split signals: `--password-file` 若必须先于缓存交付，且缓存设计挡住该通道，再拆成后续里程碑。密钥轮换不并入本阶段。
