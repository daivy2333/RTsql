# Iteration 003 / Cycle 000: 收尾回归——全量分批套件 + S1–S29 端到端 + change 结构自检

## Plan Context

- Status: ready
- Cycle Type: initial

**Cycle Scope**

- Change tasks: T7（change `tasks.md` Iteration 003）
- Inherited scope: MS61 Scope 与 Non-goals（`proposal.md`）；Iteration 000/001/002/004/005/006 全部 Review Result `accepted` 的改动与验证结论（沿用规则见公共规则›验证）；全量档分级与其理由（`tasks.md` Iteration 003 验证边界：catalog 行格式尾段与 DDL 计划公共臂属跨模块公共面 + 到达里程碑门槛，公共规则›验证 预算情形 1 与 2）；M19 串行分批纪律。
- Excluded scope: 任何产品代码与测试文件修改；与改动无关的失败测试的修复（记录即停止）；bench 对比、真机/网络面验证；F10/F11/F12/F13 的处置（既定不修复）；ISS54/55/56 条目关闭与 M 规范登记（主仓库 recorder/maintainer 职责）。

**Objective**

MS61 change 的收尾稳定结果一次达成：①全量分批套件（M19 配方）每批 0 failed 且覆盖对账 0/0/0；②proposal 场景表 S1–S29 的 CLI 真实入口判定逐行通过（当轮运行或注明来源的沿用）；③change 结构自检四项成立。三者全部满足后 Iteration 003 完成、Map 收口。

**Investigation Facts**

- Starting point: 分支 `changes/ms61-sql-declarations-and-system-tables`，HEAD `9735bd6`（36aab42 之后唯一后继提交，即 006 Review 提交），工作区干净。六个实施 Iteration 全部 accepted；最终实施 Act Response 为 `36aab42`（Iteration 006），其验证结论（GREEN 7 目标批全 0 failed——planner 113/0、table_alias 19/0 实测计数；CLI S29 三形态；孤儿函数与旧注释 grep 零匹配；构建无代码警告）经 006 Plan Review（`9735bd6`）独立核对后沿用，覆盖未变化。变更前 GREEN 态成立：各 Iteration 受影响回归批均 0 failed（000–006 各 Cycle 验证段真实运行）。
- Current-State Evidence:
  - **测试目标清单（计划时点实测）**：`ls tests/*.rs | wc -l` = **182 个文件**；目标全集 = 182 文件 + `--lib` + `--bins` = 183 个测试目标。批次切分按 M19 等分规则：文件批数 B = ceil(N/12)（N = 执行时实际文件数；N=182 ⇒ B=16，前 10 批各 11 个 + 后 6 批各 12 个），`--lib --bins` 单独成 B00 批 ⇒ **共 17 批**。执行时以实际 `ls tests/*.rs | sort` 重新生成清单并对账（计划时数字仅作参考）。
  - **串行配方**：`.agents/runbooks/m19-batched-full-regression.md`——批内 `--test-threads=1`、每批一次独立调用、批间严格串行；计数读法 `2>&1 | grep -E "^test result: "`（冒号后恰一个空格，避免命中模块名 `result` 的测试行）；失败处理 = 先单独复核该用例再整批复核一次（复核通过按通过处理并注明首跑失败）；cargo 首个失败目标中止该批 ⇒ 复核必须整批重跑；某批跑很久/假死 → `.agents/runbooks/test-bench-diagnosis.md`。
  - **CLI 真实入口**：`cargo build --bin rtsql` 后以 `target/debug/rtsql` 运行；one-shot `:memory: "<SQL>"` 与 stdin 管道会话（多语句、`.attach` 元命令）、文件库跨进程（`rtsql new` + 会话进程）；断言退出码、JSON 输出（rows/error/sqlstate）与 stderr 文本。CLI 会话首错即中止（EXIT=3）——多形态逐条分次调用；附加库会话经 `.attach` 元命令（`src/cli/session.rs` AttachSession，确切语法经 `.help` 实测确认）。
  - **前序 Iteration CLI 端到端台账（沿用判定的来源清单）**：
    - Iteration 000（经 `001-rework.md` 交付，HEAD `3cce00b`）：S1、S3 两形态、S4、S5/S6、S7 双进程、S9/S10 逐一真实运行通过。
    - Iteration 001（`c47d5ed`）：S11（stdin 四语句分配 1、2）、S12（显式 10 → 分配 11）、S14（两形态 0A000 点名 EXIT=3）、S15（双进程重启链 id=3）、S27（dump 含 `AUTOINCREMENT` → restore → 第二库再插 [[3]]）。
    - Iteration 002（`eb3887c`，含 F1 修复后沿用注记）：S18（跨进程 `__tables` 两行 table/view）、S19（`__columns` 声明序 + 与 `rtsql schema` 类型词逐字一致）、S20（跨进程新鲜度 2→3 行 + INSERT SELECT 消费 affected 4）。
    - Iteration 004（`3d4f49d`）：S25 形态 1（裸 HAVING）与形态 2（OVER HAVING）均 42601 HAVING 文案 EXIT=3；S26 对照 `[[3]]` EXIT=0。
    - Iteration 005（`eddf506`）：S28 四形态 0A000 计算列文案 + 零副作用（file-db 变体 SELECT 42P01）+ AUTOINCREMENT 健康对照。
    - Iteration 006（`36aab42`）：S29 裸键与 ALL 两形态 42601 点名 EXIT=3 不返回行 + 聚合对照 `[[10,3]]` EXIT=0。
  - **本 change 测试足迹（全量总数差额归因输入）**：新增 `tests/auto_increment_test.rs`（Iteration 001，6 用例）、`tests/system_table_test.rs`（Iteration 002，6 用例）；修改 `tests/aggregate_test.rs`（004/006 各 +1 用例，006 并更新 004 form 3 断言）、`tests/planner_test.rs`（000 拒绝面用例 + 001 autoincrement 位置/类型用例 + 005 计算列用例）、`tests/decimal_blob_test.rs`（T4 合同测试改写）、`tests/table_alias_resolution_test.rs`（006 两处断言更新，用例数不变）、`tests/upsert_test.rs`（001 +1 S17 用例）。分支基点 master `6e7884e`。
- Code and Critical Path: 本 Iteration 无产品代码路径——T7 纯验证轮。验证对象 = 全部测试目标（182 文件 + lib/bins）与 `target/debug/rtsql` 二进制；失败诊断域按 `tasks.md` Iteration 003 Diagnostic boundary（失败按批定位，批内失败先单独复核再整批复核；与改动无关的失败不修）。

**Implementation Guidance**

- 执行顺序 T7-a → T7-b → T7-c（受影响回归集先行——全量批天然覆盖；端到端单独成类其后；结构自检收口）。
- 沿用与当轮的判定纪律：沿用行必须写明来源 Cycle/revision 与「覆盖未变化」依据（下方台账分工已给出依据，Act 核对后引用即可）；沿用行不重跑（公共规则›验证：禁止重复运行已通过的验证）。当轮行以实际退出码与输出为准，输出长时只保留能判断结果的部分。
- S25/S29 拆分行的当轮子形态共享同一 set-up（`:memory:` 建表 3 行）——同一一次 cargo build 后逐条 one-shot 顺序执行，不并发。
- 错误文案判定以 Parse error/Unsupported 后的点名文案为准；CLI 错误 JSON 可能回显语句文本（含子句字样），不硬性断言全输出不含某子句词（与 006 CLI 记录形态一致）。
- 总数对账按 M19「目标数 vs `test result:` 行数」双口径记录（`--lib --bins` 一批产出两条摘要行）；ignored 预期 2（`cli_test.rs` 长期 `#[ignore]` 校准/诊断用例，历次全量一致），实际不同时记录不判失败。

**Task Definitions**

### T7-a: 全量分批回归（全量档，M19 配方）

- Requirement/Scenario: change 收尾验证（R1–R15 已落地全部面的回归；RTM 全表）
- Depends on: Iteration 000/001/002/004/005/006 全部 accepted（已成立）
- Targets: 无产品代码与测试文件修改；验证对象 = 全部测试目标（`tests/*.rs` + `--lib`/`--bins`）
- Current behavior: 本分支从未做过全量分批回归；各 Iteration 仅运行过受影响回归批（各批 0 failed，最新 006 批 7 目标 planner 113/0、table_alias 19/0）
- Required behavior: 按 M19 等分规则完成全量分批——B00 `cargo test --lib --bins -- --test-threads=1` 单独成批；`tests/*.rs` 按执行时实际清单字典序切分（N=182 ⇒ 16 个文件批 = 10×11 + 6×12；执行时重新生成并对账），每批一次独立调用 `cargo test --test <f1> … --test <fk> -- --test-threads=1`，批间严格串行；逐批记录退出码与 passed/failed/ignored 计数；覆盖对账 missing/extra/duplicate = 0（基准 = 执行时实际文件集合，执行前后 `ls tests/*.rs | sort` 的 diff 一致）；总数记录 + 与参考基线的差额按本 change 测试足迹归因（基线陈旧时按 M19 基线失效处理，不为对上基线调整判据）。全量结论 = 每一批各自 0 failed；缺一批不得声明全量通过。
- Preserve: 不修改 `src/` 与 `tests/`；不新增判定脚本/封装命令/专用参数；并行度 1（批内与批间）；失败处理按 Runbook（先单独复核再整批复核一次，注明首跑失败）。
- Forbidden: 不为对账调整判据或基准数字；不并发多批；不修与本次改动无关的失败测试。
- First test: B00 批即首测——`cargo test --lib --bins -- --test-threads=1`，预期退出码 0、摘要 failed=0（变更前 GREEN 态：受影响回归批全部 0 failed 已由各 Cycle 真实运行）。
- GREEN condition: 全部批次（B00 + 文件批）退出码 0 且摘要 failed 计数 0；覆盖对账 0/0/0；批次表、总数双口径与差额归因记录完整。
- Verification: 批次表（每批一行：批号、目标列表、退出码、passed/failed/ignored）写入 Act Response；失败含义：某批复核后仍 failed → 记录测试名、现象与首跑/复核两次结果，阻塞交接（失败涉及本 change 改动面即回归，返回 Plan；与改动无关的失败不修，停止交用户裁定）。
- Stop when: 出现无法归因到本 change 测试足迹或基线漂移的失败；或失败测试位于本 change 改动面（回归）——两者均停止报告，不第四次盲试。

### T7-b: S1–S29 CLI 端到端逐行判定（真实入口）

- Requirement/Scenario: proposal 场景表 S1–S29 的 CLI 判定行
- Depends on: T7-a
- Targets: 无代码；验证对象 = `target/debug/rtsql` 二进制真实入口（`cargo build --bin rtsql` 重建后）
- Current behavior: 各 Iteration 已按自身完成判据运行过 CLI 端到端子集（Investigation Facts 台账）；收尾 HEAD 从未做整表逐行判定
- Required behavior: 按下方台账分工逐行判定——「当轮」行经真实入口当轮运行并断言所列可观察结果（退出码、JSON 输出、stderr 文本）；「沿用」行以既有结论计入并注明来源与覆盖未变化依据（公共规则›验证：产生后覆盖未变化的结论直接沿用）。29 行全部判定通过本 task 才完成。

**S1–S29 判定台账**（命令形态列的建表插数 set-up：S2/S25/S29 = `t(a INT, b INT)` 含 3 行；其余见行内说明）：

| 行 | 执行方式 | 命令形态（真实入口） | 判定（可观察结果） | 来源 / 覆盖未变化依据 |
|---|---|---|---|---|
| S1 | 沿用 | — | 42601、文案含 OVER 与 aggregate、EXIT≠0 | 000/001-rework（`3cce00b`）；aggregate.rs 与 OVER 两检查点其后零触碰；S1 SELECT 注册聚合 ⇒ 004/006 守卫 no-op |
| S2 | 当轮 | `:memory:` 建表 3 行 + `SELECT a, COUNT(*) OVER () FROM t` | EXIT=3、42601、文案含 OVER 与 aggregate、不返回行 | — |
| S3 | 沿用 | — | 两形态均 42601 OVER 点名、EXIT=3 | 001-rework（`3cce00b` 两形态 CLI 实测）；依据同 S1 |
| S4 | 沿用 | — | SERIAL 点名拒绝、EXIT≠0 | 001-rework（`3cce00b`）；`convert_data_type` Custom 臂其后零触碰 |
| S5 | 沿用 | — | 0A000 `GENERATED ALWAYS AS IDENTITY` | 001-rework（`3cce00b`）；005 判别重构后 IDENTITY 两文案逐字节保持（005 diff Preserve + planner 113/0 见证） |
| S6 | 沿用 | — | 0A000 `GENERATED BY DEFAULT AS IDENTITY` | 同 S5 |
| S7 | 沿用 | — | 进程 1 TEMPORARY 点名拒绝；进程 2 `SELECT * FROM tmp` 42P01 | 001-rework（`3cce00b` 双进程文件库）；TEMP 拒绝臂其后零触碰 |
| S8 | 当轮 | `:memory:` 两次调用：`CREATE TEMP TABLE tmp(a INT)`；`CREATE TEMP VIEW v AS SELECT 1` | 前者 0A000 `Unsupported statement type: TEMPORARY TABLE`、EXIT=3；后者既有 TEMPORARY VIEW 拒绝（0A000 族）、EXIT=3 | — |
| S9 | 沿用 | — | 0A000 `NON-INTEGER PRIMARY KEY` | 001-rework（`3cce00b`）；PK 类型门其后零触碰 |
| S10 | 沿用 | — | 同 S9 | 同 S9 |
| S11 | 沿用 | — | 分配 1、2 递增不重复、EXIT=0 | 001（`c47d5ed` stdin 四语句）；其后无可观察变化：002 渲染转发逐字节、004/006 守卫对本组语句 no-op、005 异臂 |
| S12 | 沿用 | — | 显式 10 接受、下一分配 11、EXIT=0 | 001（`c47d5ed`）；依据同 S11 |
| S13 | 当轮 | `:memory:` 建自增表 + `INSERT INTO t VALUES (NULL,'q')` + `SELECT id FROM t` | rows [[1]]、EXIT=0（NULL 主键位分配，不落无键行） | — |
| S14 | 沿用 | — | 非 PK 列与 TEXT PK 两形态按固定顺序 0A000 点名、EXIT=3 | 001（`c47d5ed` one-shot 两形态）；校验顺序其后零触碰 |
| S15 | 沿用 | — | reopen 后分配 3、EXIT=0 | 001（`c47d5ed` 双进程文件库）；分配/推导面其后零触碰 |
| S16 | 当轮 | 文件库两进程：进程 1 stdin 会话 `CREATE` 自增表 + `BEGIN; INSERT INTO t(b) VALUES('x'); ROLLBACK;`；进程 2 `INSERT INTO t(b) VALUES('y')` + `SELECT id FROM t` | 进程 2 rows [[1]]、EXIT=0（未提交分配值 n 复用许可；表内值不重复） | — |
| S17 | 当轮 | `:memory:` 建自增表后按 `tests/upsert_test.rs` 既有 S17 两形态 SQL 字面 one-shot 重放（DO NOTHING / DO UPDATE） | DO NOTHING 分配后插入；DO UPDATE 命中冲突行完成更新；退出码与行结果与用例断言一致 | — |
| S18 | 沿用 | — | `__tables` 两行 kind=table/view、EXIT=0 | 002（`eb3887c` 跨进程，F1 修复后沿用注记在案）；系统读面其后零触碰 |
| S19 | 沿用 | — | `__columns` 声明序、类型词与 `rtsql schema` 逐字一致 | 同 S18 |
| S20 | 沿用 | — | 组合读面可用 + 同文本查询第二次多一行 + INSERT SELECT 消费 EXIT=0 | 同 S18；004/006 守卫对本组语句（无 GROUP BY/HAVING）no-op |
| S21 | 当轮 | `:memory:` 三次调用：`CREATE TABLE __tables(x INT)`；`INSERT INTO __tables VALUES(1)`；`SELECT COUNT(*) FROM __tables` | 前两者 EXIT=3（保留名拒绝 / 42P01 TableNotFound）；第三者 EXIT=0 rows [[0]] | — |
| S22 | 当轮 | 临时目录两库；stdin 会话经 `.attach` 附加 att 库后 `SELECT * FROM att.__tables` | 42P01、EXIT=3（v1 边界点名不静默） | — |
| S23 | 当轮 | 文件库两进程：进程 1 stdin 会话建自增表 + `INSERT INTO t VALUES (9223372036854775807,'x')` + `INSERT INTO t(b) VALUES('y')`；进程 2 `SELECT COUNT(*) FROM t` | 第三条报 `AUTOINCREMENT counter overflow for table 't'`、EXIT=3（前两条已提交）；进程 2 rows [[1]]（无回绕负值行） | — |
| S24 | 当轮 | 文件库两进程：进程 1 建普通表 n(a INT) + 自增表 t 并各插行；进程 2 向 n 再插 + 向 t 再插 + `SELECT id FROM t ORDER BY id` | 两表插入均 EXIT=0（无标记行 compat 读正常）；自增表 rows 接续（标记跨重启保持） | — |
| S25 | 沿用 + 当轮 | 形态 1/2 沿用；四子形态当轮（`:memory:` 建表 3 行）：子查询源、CTAS 源、`CREATE VIEW v AS SELECT a FROM t HAVING COUNT(*) > 0`、并存 `SELECT a FROM t GROUP BY a HAVING COUNT(*) > 0` | 形态 1/2：42601 文案含 HAVING 与 aggregate、EXIT=3（004 记录）；当轮四子形态：42601、EXIT=3、不返回行——并存形态文案为 GROUP BY（块内先序，与 006 用例形态④同面），消费三形态文案含 HAVING 与 aggregate | 形态 1/2 来源 004（`3d4f49d`）：006 守卫仅命中 group_by 非空，本两形态 group_by 为空 no-op；消费/并存经同一 `build_query` 单点守卫（004 Investigation Facts + 006 diff 核实） |
| S26 | 沿用 | — | 聚合 HAVING rows [[3]]、EXIT=0（守卫零误伤） | 004（`3d4f49d`）：has_aggregates ⇒ 守卫结构性 no-op；006 单元对照 [[10,3]] 聚合通路见证 |
| S27 | 沿用 | — | dump 含 `AUTOINCREMENT`、restore 后标记保持、分配接续 [[3]] | 001（`c47d5ed` dump→restore 链）；渲染面 `create_table_sql` 其后零触碰 |
| S28 | 沿用 | — | 四形态 0A000 计算列文案 + 42P01 零副作用 + 健康对照 EXIT=0 | 005（`eddf506`）；Generated 臂其后零触碰 |
| S29 | 沿用 + 当轮 | 裸键/ALL/聚合对照沿用；四子形态当轮（`:memory:` 建表 3 行）：限定键 `SELECT b FROM t GROUP BY t.b`、子查询源、CTAS 源、`CREATE VIEW v AS SELECT b FROM t GROUP BY b` | 沿用：42601 点名 + EXIT=3 不返回行、对照 [[10,3]] EXIT=0（006 记录）；当轮四子形态：42601、文案含 GROUP BY 与 aggregate、EXIT=3、不返回行 | 裸键/ALL/对照来源 006（`36aab42`）：单守卫无按形态分支，限定键/子查询/CTAS/视图消费经同一 `build_query`（006 Investigation Facts，004 已对 HAVING 同面核实） |

- Preserve: 沿用行不得重跑；当轮行断言以 CLI 实际输出与退出码为准；`:memory:` 与文件库形态按台账列明执行。
- Forbidden: 不为判定新增脚本/封装/专用参数；不过滤改造输出（读数用现成通用工具单步管道）。
- First test: 首个当轮行（S2）的 one-shot 调用即首测——预期 EXIT=3、42601、文案含 OVER 与 aggregate（当前 HEAD 该行为已由 006 单元面与 CLI 同族形态落地，属收尾复核而非 RED 观察）。
- GREEN condition: 台账 29 行逐行有「当轮实际观察」或「沿用来源 + 覆盖未变化依据」，且观察/沿用均符合判定列。
- Verification: Act Response 逐行记录（当轮行记命令与实际输出摘要；沿用行记来源 Cycle/revision 与依据）；失败含义：某当轮行观察与判定不符即回归或台账有误 → 阻塞交接；某沿用行的覆盖未变化依据核对不成立 → 该行升级当轮运行并在 Response 记录升级原因（升级本身不算失败）。
- Stop when: 同一子形态两次观察互相矛盾（偶发疑点按公共规则一次复核后仍矛盾）→ 停止报告。

### T7-c: change 结构自检

- Requirement/Scenario: 公共规则›验证 change 结构自检（收尾完成判据组成部分）
- Depends on: T7-a、T7-b
- Targets: change 产物文件只读核对；无修改
- Current behavior: 六个实施 Iteration accepted、产物在位（计划时点核对：`iterations/` 七目录——000 含 `000-initial.md` + `001-rework.md` 两个 Cycle，其余各一；`Review Result` 终态全部 `accepted`）
- Required behavior: 四项逐项核对成立——① `tasks.md` 状态与实际完成一致（Map 六实施 Iteration accepted、T1–T10 全部落地、RTM R1–R15 行 First Test 均已建立且 GREEN）；② `design.md` 与已实现行为一致（D1–D11 各决定与已落地拒绝/生效/系统表面一致，含 D8 修正注与 D11 注释推翻处置的落地）；③ Iteration 与 Cycle 文件齐全（每 Iteration 目录含 Cycle 文件，Act Response `Status` / Plan Review `Review Result` 字段与流程状态一致）；④ `Review Result` 与流程状态一致（无 `pending` 遗留——本 Cycle 完成前 003 的 Review 保持 `pending` 属流程内状态，不属不一致）。
- Preserve: 已冻结 Cycle 产物不改写；发现不一致只报告不修补。
- Forbidden: 不改写任何 Cycle 文件、design、tasks 来「对齐」自检结果。
- First test: 自检即判定——文件与字段只读核对，逐项在 Act Response 记录成立/不一致。
- GREEN condition: 四项全部成立且逐项有核对记录。
- Verification: Act Response 自检节逐项写明核对对象与结论。
- Stop when: 任一项不一致 → 阻塞交接，交 Plan/用户裁定。

**Invariants**

- 全程串行：cargo 批内 `--test-threads=1`、批间顺序、CLI 逐条顺序执行；不并发多批。
- 判定直接以退出码与原生输出为准；不新增判定层、身份证明机制或封装命令（公共规则›验证、行为约束）。
- 沿用结论注明来源；已通过验证不重复运行（禁止以重跑增强信心）。
- 无产品代码变更：`src/` 与 `tests/` 零改动；失败不修，按纪律记录并停止。
- 发现新的实质缺陷不就地修复：候选写入 Act Response（Experience Candidates），按 goal G2 路径处置。

**Acceptance**

- A1（T7-a）：全量分批套件每批退出码 0 且 failed=0；覆盖对账 missing/extra/duplicate 全 0；批次表、总数双口径与差额归因完整（R1–R15 回归面收口）。
- A2（T7-b）：S1–S29 台账逐行通过——当轮行实测符合判定列，沿用行来源与覆盖未变化依据成立。
- A3（T7-c）：change 结构自检四项成立。
- 映射：A1→批次表与对账记录；A2→S 台账（当轮/沿用两列逐行记录）；A3→Act Response 自检节。

**Verification**

- A1 → T7-a 批次表（每批退出码 + 三项计数 + 对账结果）；通过依据：全部批次 failed=0 且对账 0/0/0。
- A2 → T7-b 台账逐行记录；通过依据：29 行均有当轮观察或合规沿用，且与判定列一致。
- A3 → T7-c 自检节；通过依据：四项逐项成立。
- 失败含义见各 Task Definition；任一 task 阻塞即整体阻塞（Gate 5），不执行下游 task。

**Gate 2 Readiness**

Gate 2 全部 PASS（2026-11-29）：Step 5 审查逐项通过（无 TBD/TODO；无未批准裁剪——台账分工覆盖 S1–S29 全部判定行，沿用行均有来源与覆盖未变化依据；`tasks.md` Iteration 003 条目（全量档、Depends=001/002/004/005/006、S1–S29）与 `design.md` 责任边界与本文件一致；Current-State Evidence 出自本轮 Plan 实际读核（runbook 配方、proposal 场景表、000–006 六个 Cycle 的 CLI 验证台账、`ls tests/*.rs` 计数、attach 会话机制）与前序 accepted Review 沿用；三个执行依据完整含 Targets/行为/Preserve/Forbidden/First test/GREEN/Stop when；验证对象与失败诊断域已定位（测试目标全集 + CLI 二进制；批定位诊断）；无无关范围；Map 覆盖完整（003 为最后一个 Iteration）、收尾分级 = 全量档（理由已记录于 tasks.md 并符合公共规则›验证 预算情形）明确；Act 只读公共规则、本文件与 Runbook 即可执行（配方与判定列自包含，无需回读前序 Cycle）；非实质未知项留在 Risks and Notes（`.attach` 语法、基线陈旧性）；验证直接判定且无身份机制/判定层）；RTM 无 Missing、无 Simplified（003 为验证轮，映射经 A1–A3 → T7-a/b/c）；设计闭合（无设计 TBD——本 Iteration 无行为变更）；Persisted Evidence none（批次表进 Act Response，不建 Evidence 目录）。计划批准依据：goal 派发授权声明（Gate 2 检查点按注入范围视为批准，检查标准未降低）。无 BLOCKED、无 SKIPPED。

**Risks and Notes**

- 参考基线陈旧性：runbook 最近全量实例（2026-11-17 ms52，16 批退出码 0）对当时工作区有效；本分支自 master `6e7884e` 分出后主侧可能前移，旧基线不得作为通过判据——差额归因以执行时实际计数为准（M19 基线失效处理），归因输入见 Investigation Facts 测试足迹。
- ignored 预期 2（历次全量一致）；实际计数不同时记录并归因，不判失败。
- S22 的 `.attach` 元命令确切语法属非实质未知（判定固定为 42P01 不变）；Act 经 `.help` 或 `src/cli/session.rs` 确认后执行，发现 CLI 无附加库入口时按能力边界阻塞交接（该形态已由 002 单元断言覆盖，升级当轮失败不成立）。
- 批次耗时过长或假死：按 `.agents/runbooks/test-bench-diagnosis.md` 区分死锁/空转/setup 过重；不盲目重跑。
- S16/S17/S22–S24 的当轮命令字面（会话事务、upsert 字面、attach 语法）为最短操作形态；Act 按实际 CLI 能力微调字面不属偏差，判定列不变。
- 本 Iteration 无 `required` Persisted Evidence（Mode: none）；批次表属交付记录，写入 Act Response。

## Act Response

- Status: reported（待 act 执行）

（act 填写）

## Plan Review

- Review Result: pending

（Plan 填写）
