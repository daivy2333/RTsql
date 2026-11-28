# I076 DETACH 注销附加库语句

- **方向**：重评触发条件为 REPL（I067）或 serve/PG 长会话形态（I071）落地——届时 sqlparser 版本与自有元命令通道（REPL 元命令形态可能优先于 SQL 语句）可能已改变实现结论；触发前不实施。MS58 已按 REPL 元命令形态把卸下附加库纳入路线。
- **依据**：MS20 一期提供 `ATTACH '<path>' AS <alias>` 会话内注册附加库，但无对应 DETACH 注销能力；2026-09-29 MS20 一期 Plan 期用户裁定豁免（change proposal 假设 5，含原话）——sqlparser 0.44 无 DETACH 关键字/AST 变体且 `Statement` 枚举不可扩展，实现须引入文本级预解析（破坏「无自研分片器」不变量，`src/cli/mod.rs::run_sql` 现依赖 `parse_stage` 整体解析）或语义挪用 `DEALLOCATE`/`DISCARD`（违背错误面诚实纪律）；one-shot 形态下注册面随进程退出释放，DETACH 无真实消费场景。
- **影响**：one-shot 形态无实质缺失；长会话形态落地后用户挂错库无法卸下、附加库锁被长会话持续持有。
- **状态**：proposed（2026-09-29 登记，MS20 一期豁免转登记；已由 MS58 纳入路线，未实施；2026-10-19 用户裁定优先级第 29 位）
