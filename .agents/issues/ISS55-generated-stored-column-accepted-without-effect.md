# GENERATED ALWAYS AS (expr) STORED 计算列被静默接受为普通列

- Status: closed
- Filed: 2026-11-29
- Source: act 于 MS61 change 001-rework Cycle 执行中发现（2026-11-29，提交 `3cce00b` 的 Act Response「Experience Candidates」范围外缺陷候选）；本条按用户 goal 指令授权登记（M23）
- Environment: Linux x86_64（WSL2）。证据两处：① MS61 change 分支 `changes/ms61-sql-declarations-and-system-tables` 提交 `3cce00b` 的代码，act 当会话 `target/debug/rtsql`（change worktree 内，库 `:memory:`）CLI 实测；② master 复核用 release 二进制 `target/release/rtsql`（构建于 2026-11-29 14:52，源码介于 `ede3304` 与 `7678ad8` 之间；master HEAD `b1dfe1e` 此后仅 docs 提交，`src/parser/planner/ddl_dml.rs` 未变），库为 `:memory:`

## 缺陷描述

预期：`GENERATED ALWAYS AS (expr) STORED` 计算列声明要么生效（列值由表达式计算并维护），要么在计划期点名拒绝——不得静默接受为不生效的普通列（公共规则 › Plan 调查 实质问题口径：声明被接受但不生效，与 ISS50–ISS53 同类）。

实际：声明被静默接受，建成普通可写列，无任何计算语义，无错误无告警。生成列计入插入列数——不提供该列的值即报列数错误，而非按表达式自动计算。

复现（两处实测一致，单次调用两条语句）：

| 语句 | 实际 | 应有 |
|---|---|---|
| `CREATE TABLE c (a INT, b INT GENERATED ALWAYS AS (a+1) STORED)` | 计划期成功建表，无错误 | 计算列生效，或点名拒绝 |
| `INSERT INTO c VALUES (1)`（两列表只提供一列值） | 报 `Parse error: INSERT INTO 'c' expects 2 values, got 1`（42601）——生成列按普通列计入插入列数，不自动计算 | 生成列生效时，只插 `a` 即可，`b` 按 `a+1` 计算 |

- act 实测（2026-11-29，`3cce00b`，change worktree CLI）：CREATE 计划期成功；随后 `INSERT INTO c VALUES (1)` 报 `expects 2 values, got 1`（42601）。
- master 复核（2026-11-29 本条登记时真实运行，`target/release/rtsql :memory:`）：第 1 条语句 `{"affected_rows":0}`，第 2 条语句报 `{"error":"statement 2 of 2 failed: Parse error: INSERT INTO 'c' expects 2 values, got 1; statement: INSERT INTO c VALUES (1); previous statement(s) were committed","sqlstate":"42601"}`，退出码 3——错误位于第 2 条语句且前面语句已提交，同时证明 CREATE 成功。

对照：同属 GENERATED 面的 `GENERATED ALWAYS/BY DEFAULT AS IDENTITY`（自增列）已在 MS61 change Iteration 000 T2 改为计划期点名拒绝（0A000，`3cce00b`）；计算列（`ColumnOption::Generated` 变体的 `ExpStored` 形态）保持既有忽略行为。两者同属 GENERATED 声明面但缺陷对象不同——计算列（本条）与自增列（ISS51）。

位置：`src/parser/planner/ddl_dml.rs::extract_column_constraints` 对 `ColumnOption::Generated` 的处理——master 现状该变体落入 `_ => {}` 兜底被忽略（`ddl_dml.rs:1116-1156`，catch-all 现址 :1151）；MS61 change T2（`3cce00b`）新增的 `Generated` 臂只点名拒绝 `generated_as` 为 `Always`/`ByDefault` 的 IDENTITY 形态（`ddl_dml.rs:1167-1186`），`ExpStored`（`GENERATED ALWAYS AS (expr) STORED` 计算列）显式保持既有忽略行为（`001-rework.md` Act Response「与计划的偏差」第 2 条）。根因 Confirmed（静态读码 + 两处实测）。

## 影响

声明了计算列的表建成后，该列不具备任何计算语义：写入方必须为生成列显式提供值（计入插入列数，缺值即 42601），存入值与声明表达式完全无关。应用以为列值由表达式维护，实际由插入方任意决定。当前无故障爆发（MS61 act 执行中发现），但任何使用计算列声明的建表都会静默得到与声明相反的语义。

## 事件记录

None。没有故障现场，缺陷由 MS61 change 001-rework Cycle 的 act CLI 实测发现。

2026-11-30 修复收尾：缺陷经 change `ms61-sql-declarations-and-system-tables` 增补 Iteration 005 T9 修复（经用户中途 ISS 规则：goal 指令 + M23）——GENERATED 计算列族计划期点名拒绝（覆盖 `GENERATED ALWAYS AS (expr) STORED` 等形态）；交付提交 `7d850c9`，Review Result accepted（`bfc10cb`）。

## 处置

scheduled → 活跃 change ms61-sql-declarations-and-system-tables 增补 Iteration 解决（用户 goal 指令授权「中途发现的 iss 登记后在当前 change 增补 iter 解决」，M23 常设规则；2026-11-29）。预期行为口径：计算列生效或点名拒绝，不得静默接受不生效。

2026-11-30 关闭（用户 goal 指令，autopilot 派发 experience-recorder 执行）：修复由 change `ms61-sql-declarations-and-system-tables` 经用户中途 ISS 规则（goal 指令 + M23）以增补 Iteration 005 交付并收尾——Review Result accepted（`bfc10cb`），First Test `tests/planner_test.rs::generated_computed_column_is_named_rejected` 在收尾全量回归（Iteration 003：17 批 2800/0/3 + one-shot CLI 端到端 S1–S29）GREEN，MS61 Status: completed（2026-11-30），change 已归档，全文在合并提交 `5713803` 第二父血统（`5713803^2^` = `27bf8df`）。处置指针：fixed → ms61-sql-declarations-and-system-tables（Iteration 005）。

## 证据

- 来源：MS61 change worktree `.agents/changes/ms61-sql-declarations-and-system-tables/iterations/000-initial/001-rework.md` Act Response「Experience Candidates」与「与计划的偏差」（分支 `changes/ms61-sql-declarations-and-system-tables` 提交 `3cce00b`，2026-11-29）。
- master 复核命令与输出见上文复现段（2026-11-29，本条登记时真实运行，release 二进制 `target/release/rtsql`）。
- 关联条目：ISS50–ISS53（同类「声明被接受但不生效」家族）；ISS51（同属 GENERATED 面的自增列缺陷，本条为计算列缺陷，两者对象不同故分立条目）。
