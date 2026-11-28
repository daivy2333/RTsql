# MS56 加密库伴生文件的机密性

- Status: completed（2026-11-25。change `ms56-sidecar-confidentiality` 已归档，全文在 git 历史中。Iteration 000 与 001 的 Review Result 均为 accepted。加密库新写入的 WAL 帧是密封信封，新 checkpoint 位点是 56 字节密封位点。明文库的这两份文件仍是现有明文。错钥仍是退出码 5，密封认证失败是退出码 1。升级前的明文帧与 16/24 字节旧位点仍可用于恢复。收尾全量 16 批，每批退出码 0、failed 为 0）
- Outcome: 加密库的 WAL 与 checkpoint 有已确认的威胁模型和兼容要求。确认后实施，则行内容不再留在可重放的明文日志里，checkpoint 不再公开恢复元数据；错钥、旧明文库和恢复失败各有确定结果。确认后不实施，主文件加密保持现状，也同样完成本阶段。算法仍用现有的 AES-GCM 与 Argon2id。
- Rationale: 主库文件已经加密，伴生文件仍可能泄露行内容或恢复元数据。这是同一条机密性上的缺口。密钥如何输入用另一次验收。
- Dependencies: None
- Scope: I060。先确认威胁模型和兼容要求，再决定 WAL 帧与 checkpoint 载荷是否加密。范围包含密钥派生、认证、旧明文库、错钥拒绝和恢复失败。
- Non-goals: 密钥缓存、密钥轮换、`--password-file`、加密性能基线、更换算法、跨文件一次提交。
- Stable result: 后续密钥缓存和恢复可以按本阶段的结论处理加密库的伴生文件。
- Related changes: ms56-sidecar-confidentiality（已完成收尾并归档，全文在 git 历史中）
- Consumes: I060
- Split signals: WAL 帧与 checkpoint 若不能用同一次恢复和错钥测试判断，分成两个 change，不新编号。两者格式若分叉到可以独立交付、独立回退，再拆里程碑。
