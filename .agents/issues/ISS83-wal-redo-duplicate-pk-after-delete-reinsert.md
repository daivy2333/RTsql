# 同一事务内删除某主键行再以同一主键插入后，WAL 重放重建索引把同一主键判成重复，该库此后无法打开

- Status: closed
- Filed: 2026-12-06
- Source: 依赖方项目 ewf（`/home/daivy/projects/ewf-cli`）的 MS01 变更实施反馈（Act Response，迭代 003 / Cycle 000-initial，提交 `0297c03`）登记的 Issue 候选；用户 2026-12-06 指令「登记iss就好」构成登记授权。
- Environment: Linux x86_64（WSL2）。证据 revision：master `55985e8`（登记时 HEAD）；`src/wal/recovery.rs` 最近改动为 `7881b71`。工具链 rustc 1.99.1 / cargo 1.99.1。本条含 2026-12-06 实跑核验（纯 RTsql 脚本复现与依赖方 ewf 命令面复现，见证据节）。

## 缺陷描述

预期：一次已提交的「删除主键行 → 以同一主键插入」之后，WAL 重放重建索引应把该主键的存活版本判为一条；库应能正常打开。

实际：重放重建索引时，同一主键在两条链上各有一个「已提交 ∧ 非墓碑」的版本，被判为跨链重复主键，重放失败，报 `WAL error: WAL redo failed: index rebuild: table '<表>' duplicate PK across chains`。此后该库任何一次打开都失败（含只读打开、完整性检查），库不可用。

位置：`src/wal/recovery.rs:1938` 的判重分支——重放扫描数据页收集各 slot 的版本头后，按「键」分桶，桶内以 `Value::equals` 比对存活版本的主键值，命中即报该错（`src/wal/recovery.rs:1889` 起的链尾回溯段，1932-1943 行）。该段已对「同一主键被建两次条目」有链回溯处理（`src/wal/recovery.rs:1911` 起：已回滚版本不是存活版本、也不抑制其前驱版本），但把「已提交删除之后的同主键重插」判成两条存活链。

## 影响

- 影响面：所有会「删除主键行后再以同一主键插入」的写入方。触发条件是删除与重插在同一事务内提交，且此后发生一次 WAL 重放（未 checkpoint 的会话之后重开，或崩溃后重开）。
- 依赖方 ewf 的实际触发路径：`ewf migrate` 把 `ewf_table_map` 整表清空后重写（同一主键被删后重插），随后 `ewf put` 写入一行，进程在会话关闭前被杀；此后再执行 `ewf status` 与 `ewf check` 均以退出码 9 失败，库不可用。库内数据未被改写，但无法打开。
- 未爆发的条件：删除与重插分处两个事务（各自提交）；改用 `UPDATE` 改写同一行而不删后重插；删后重插之后不再发生任何写入；迁移后的写入所在会话正常关闭（WAL 被 checkpoint 截断）。

## 事件记录

- 2026-12-06 21:40–22:10，依赖方 ewf 的 MS01 变更实施（迭代 003）在计划要求的用例 `entry::tests::writes_after_migration_record_new_version` 上失败，报 `WAL error: WAL redo failed: index rebuild: table 'ewf_table_map' duplicate PK across chains`。
- 定向排查：用不含 ewf 代码的纯 RTsql 脚本复现——建表 → 插入主键 1 → 一个事务内 `DELETE` 该行再以同一主键 `INSERT` → 提交 → 关闭 → 之后写入一行并让会话未干净关闭 → 重开即报该错。对照组：同一场景改为 `UPDATE` 同一行则通过；删后重插之后不发生写入则通过；删除与重插分处两个事务（各自自动提交）则通过。
- 依赖方命令面复现：迁移 → 写入 → 进程未干净关闭 → `ewf status` 与 `ewf check` 均报 `ewf: 错误: 存储操作失败: <库路径>: WAL error: WAL redo failed: index rebuild: table 'ewf_table_map' duplicate PK across chains`，退出码 9。
- 根因：Inferred——指向 `src/wal/recovery.rs` 的索引重建判重逻辑把已提交删除后的同主键重插算作两条存活链。未在本仓库内做源码级确认，未验证修复方向。
- 检测：打开库时报 `WAL redo failed` 并点名表名；依赖方的完整性检查同样失败。
- 恢复：未确认——库打不开；WAL 记录仍在文件里，未验证经修复后能否重放恢复，也未验证有无绕开重放的恢复路径。

## 处置

2026-12-07 fixed → change `2026-12-06-committed-tombstone-recovery`（收尾合并 `4702afe`；目录全文在提交 `c4a6cbe`，取回法 `git show c4a6cbe:.agents/changes/2026-12-06-committed-tombstone-recovery/<path>`）：交付 = Iteration 000 `000-committed-delete-classification`——重放索引重建把位点之前已提交的删除判为墓碑、不再为已删行建条目（`src/wal/recovery.rs` `rebuild_pk_indexes`），关闭本条主表现（重放报 `duplicate PK across chains` 拒开、被删行的主键/唯一值被占用）；Iteration 001 `001-unfinished-and-aborted-tx-recovery`——恢复中和集合扩为「已知未提交」（Begin 已落盘且无终结记录落盘的事务）、索引重建门控随该集合、checkpoint 为未结束事务在位点之后保留 Begin 标记，未结束与已回滚事务经 `checkpoint()`、`close()` 或页驱逐落盘的修改重开后不生效。已回滚删除丢行与未结束事务生效两项候选随本变更处置，未另登记。

- 核验（2026-12-07，收尾合并 `4702afe`）：修复前拒开的样本库经修复后重放打开且数据正确（夹具 `tests/fixtures/committed-tombstone/`，`database_left_unopenable_by_old_recovery_opens`），登记时未确认项中的「重放失败后库内数据能否经修复后完整重放恢复」随此关闭；「带唯一索引的表」形态由 S1.3 覆盖，TEXT 主键由 S1.5/S2.4 覆盖；组合主键无可达场景（proposal 明确不做，P4）。关闭依据：两个 Iteration Review Result 均 `accepted`（2026-12-07），收尾验证 M19 分批串行全量 3077 passed / 0 failed / 3 ignored、覆盖对账三项 0；验证结论沿用 change 产物，收尾合并后 `src/`、`tests/` 无后续改动，覆盖未变化，不重跑。上述「修复方向」与本条缺陷位置（`recovery.rs:1938` 判重分支）即 Iteration 000 D1 的落点，行号以登记时 revision 为现场。

- 修复方向：重放的索引重建在判「同一主键重复」时，应把「已提交删除」之后的同主键重插算作该主键的一条存活链；现有链回溯逻辑对已回滚版本有处理，对已提交删除后的重插没有。
- 依赖方侧的规避（ewf）：把 `ewf_table_map` 的迁移改写从「整表清空后重写」换成「按主键逐行 `UPDATE` / `DELETE` / `INSERT`」，避免同一主键在同一事务内被删后重插。该改法要改 ewf 侧设计里已定稿的映射重写规则，属设计变更，由 ewf 侧 plan 决定，本条不代为决策。

编号说明：顺延编号 ISS83（登记时 `.agents/issues/` 为 ISS69、ISS70、ISS82，git 历史最大编号 ISS82；已归档编号不复用）。

## 证据

- 纯 RTsql 复现（2026-12-06，不涉及 ewf 代码；以库 API 脚本实跑）：
  - 建表 `CREATE TABLE t_map (id INTEGER PRIMARY KEY, entry_type TEXT NOT NULL, table_name TEXT NOT NULL)` 与 `CREATE TABLE t_items (id INTEGER PRIMARY KEY AUTOINCREMENT, k TEXT NOT NULL)` → 成功。
  - 插入映射行 `INSERT INTO t_map (id, entry_type, table_name) VALUES (1, 'ms', 't_items')` → 成功。
  - 事务内 `DELETE FROM t_map` 后 `INSERT INTO t_map (id, entry_type, table_name) VALUES (1, 'ms', 't_items_v2')` → 提交成功，会话内读取正常。
  - 之后写入一行到 `t_items` 并让会话未干净关闭（不 close，直接中止进程）→ 下一次打开报 `WAL error: WAL redo failed: index rebuild: table 't_map' duplicate PK across chains`。
  - 对照组一：把删后重插换成 `UPDATE t_map SET table_name = 't_items_v2' WHERE id = 1` → 重开成功。
  - 对照组二：删后重插之后不再写入 → 重开成功。
  - 对照组三：删除与重插分处两个自动提交事务 → 重开成功。
- 依赖方 ewf 侧复现（2026-12-06，ewf 提交 `0297c03` 的代码面）：
  - 以 v1 定义建库 → 以 v2 定义推进（`ewf` 的 `store::advance`，映射表整表清空后重写）→ 关闭 → 写入一行到 `e_ms_v2` → 不关闭会话就中止进程。
  - 此后 `ewf status` → `ewf: 错误: 存储操作失败: /tmp/ewf-probe-migration/ewf.db: WAL error: WAL redo failed: index rebuild: table 'ewf_table_map' duplicate PK across chains`，退出码 9；`ewf check` 同样失败，退出码 9。
  - 对照：迁移后不写入，或写入后会话正常关闭，重开均成功（`ewf status` 报 `store_version: 2`，退出码 0）。
- 缺陷位置在案：`src/wal/recovery.rs:1938`（判重报错），链回溯段 `src/wal/recovery.rs:1889`-1943，已回滚版本处理 `src/wal/recovery.rs:1911`-1918。
- 依赖方记录：ewf 仓库 `.agents/changes/ms01-workflow-definition-and-truth-store/iterations/003-entry-io-and-e2e/000-initial.md` 的 Act Response（提交 `0297c03`）记有同一候选与两处复现要点。
- 查重：`grep -rl 'duplicate PK|索引重建|同一主键|重放' .agents/issues/` 无命中，本方向未登记过；最大编号 ISS82。
- 未确认项：重放失败后库内数据能否经修复后完整重放恢复；修复后是否还有其他形态的同类误判（例如多列复合主键、带唯一索引的表）；本条未在 RTsql 仓库内做源码级根因确认。
