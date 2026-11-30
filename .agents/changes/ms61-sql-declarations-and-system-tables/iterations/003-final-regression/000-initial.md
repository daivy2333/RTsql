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

- Status: reported

**阻塞交接（T7-b / S23 行 / Gate 4，2026-11-29，HEAD `6857ee3`）**

- **发现位置**：T7-b S23（R8：计数器越过 i64 上界的分配）当轮 CLI 判定，Gate 4 验证失败。T7-a、T7-c 已完成，T7-b 完成 28/29 行，S23 一行失败 ⇒ 按 Task Definition 失败含义（「观察与判定不符即回归或台账有误 → 阻塞交接」）与 Invariants（「无产品代码变更：失败不修」「发现新的实质缺陷不就地修复」）阻塞，不就地修复。
- **Plan 预期**：文件库两进程——进程 1 建自增表 + `INSERT INTO t VALUES (9223372036854775807,'x')` + `INSERT INTO t(b) VALUES('y')`，第三条报 `AUTOINCREMENT counter overflow for table 't'`、EXIT=3（前两条已提交）；进程 2 `SELECT COUNT(*) FROM t` = [[1]]（proposal S23：点名错误、分配失败、语句零副作用、不回绕为负；design D7：显式值 v 采纳且 next = max(next, v+1)，越过 i64::MAX 点名错误）。
- **实际观察**（同一确定性形态复现两次，非偶发，无需复核）：
  1. 文件库会话（`/tmp/ms61_cli_s23`）：三条语句全部成功 EXIT=0（第三条 `{"affected_rows":1}`）；进程 2 `SELECT id, b FROM t ORDER BY id` = `[[1,"y"],[9223372036854775807,"x"]]`，`SELECT COUNT(*) FROM t` = [[2]]——越过上界的分配**成功写行**（分配 id=1），无点名错误。
  2. `:memory:` one-shot 同字面复现：第三条 affected 1、SELECT 全表 = `[[9223372036854775807,"x"],[1,"y"]]` EXIT=0。
  3. 对照（单元用例路径）：先插显式 `9223372036854775806` 再分配——分配恰得 i64::MAX，**其后**分配报 `AUTOINCREMENT counter overflow for table 't'` EXIT=3（CLI one-shot 实测，与 `tests/auto_increment_test.rs::autoincrement_counter_overflow_is_named_error` 断言一致；该用例在全量批 B01 6/0 GREEN）——计数器机制经 Ready 路径工作正常，缺陷只在「显式 i64::MAX 为首次显式插入」这一路径。
- **诊断读码（供 Plan，非结论）**：`src/storage/data/table_manager.rs` `TableMeta::auto_increment_assign` 的 `Value::Int(v)` 臂在语句写入前调用 `auto_increment_advance`（分配先于写行，函数文档亦然）；`auto_increment_advance` 的 Unseeded 分支先 `auto_increment_derive()`（此刻树尚无本语句行 ⇒ 空树 ⇒ `Some(1)`），随后 `let next = explicit.checked_add(1).map_or(next, |c| c.max(next));`——`explicit = i64::MAX` 时 `checked_add` 为 `None`，`map_or` 回退到派生值 1 并置 `Ready(1)`，而**未**置 `Exhausted`。同一函数的 Ready 快速路径分支对溢出正确置 `Exhausted`（`else { *unit = Exhausted }`），doc 注释明文「`explicit + 1` 溢出即耗尽」——Unseeded 派生分支未落实该意图。后果还有**重启不一致**：原进程计数器 Ready(1) 链继续分配 2,3,…；新进程推导（树含 MAX）⇒ Exhausted ⇒ 全部后续分配报错。
- **影响与分类**：本 change 自身足迹（Iteration 001 / T5 / D7 面）的实质缺陷——单元套件未覆盖「显式 i64::MAX 先于任何分配」路径，收尾 CLI 行首次端到端命中；非老行为回归（AUTOINCREMENT 为本 change 新增）。不属台账有误（命令字面按 Plan Context 原样执行，proposal S23 判定列与 D7 合同一致）。按 goal G2 路径处置：由 experience-recorder 登记 Issue 后在本 change 增补 Iteration 修复（见 Experience Candidates）；修复后需重跑 S23 行（当轮）+ 受影响回归批（auto_increment_test 同域）。
- **任务清单状态**：T7-a 完成（A1 全部成立，见下）；T7-b 部分完成（28/29 行通过，S23 失败）；T7-c 完成（四项核对成立，见下）。无未开始任务。
- **工作区状态**：`src/`、`tests/` 零改动（git status 干净，本 Cycle 唯一写入 = 本文件 Act Response）；已通过 Gate：T7-a 的 Gate 3/4、T7-c 的 Gate 3/4；T7-b 的 Gate 4 在 S23 行失败。
- **恢复条件**：用户裁定按 G2 路径推进（recorder 登记 Issue → plan 增补 Iteration → act 修复），或给出其他处置指令；本 Cycle 的 S23 行在修复 Iteration 落地后重跑收口。

**实际改动**

- 无。产品代码与测试文件零改动（T7 纯验证轮）；本 Cycle 唯一文件写入为本 Act Response。

**T7-a 全量分批回归（A1 成立）**

- 配方：M19（`.agents/runbooks/m19-batched-full-regression.md`）+ 等分规则 N=182 ⇒ B=16，前 10 批各 11 文件、后 6 批各 12 文件，B00 = `--lib --bins`，共 17 批；批内 `--test-threads=1`、批间严格串行、`CARGO_BUILD_JOBS=2`（沿 2026-11-17 实例环境：32 CPU / 7.6GiB）、`CARGO_TERM_COLOR=never`；每批一次独立 `cargo test` 调用；计数读法 `^test result: `（冒号后恰一空格）。
- 批次表（每批 cargo 退出码 0；目标列表为执行时 `ls tests/*.rs | sort` 字典序切片，序号为清单行号）：

| 批 | 目标 | 退出码 | passed | failed | ignored |
|---|---|---|---|---|---|
| B00 | `--lib --bins`（lib 560 + bin 0） | 0 | 560 | 0 | 1 |
| B01 | 序 1–11（aggregate_extension_test…busy_timeout_test） | 0 | 157 | 0 | 0 |
| B02 | 序 12–22（cache_perf_test…checkpoint_test） | 0 | 71 | 0 | 0 |
| B03 | 序 23–33（cli_main_profiling_test…crypto_off_build_test；含 cli_test 162 passed / 2 ignored） | 0 | 310 | 0 | 2 |
| B04 | 序 34–44（ctas_test…decimal_blob_test；decimal_blob = 8） | 0 | 119 | 0 | 0 |
| B05 | 序 45–55（default_declaration_test…drop_table_free_test） | 0 | 109 | 0 | 0 |
| B06 | 序 56–66（e2e_test…gc_test） | 0 | 190 | 0 | 0 |
| B07 | 序 67–77（group_by_expr_test…index_page_ownership_test） | 0 | 73 | 0 | 0 |
| B08 | 序 78–88（index_range_routing_test…keyless_eq_routing_test） | 0 | 103 | 0 | 0 |
| B09 | 序 89–99（keyless_row_test…nested_loop_join_test） | 0 | 74 | 0 | 0 |
| B10 | 序 100–110（network_protocol_test…pg_messages_test） | 0 | 128 | 0 | 0 |
| B11 | 序 111–122（pg_protocol_test…query_memory_test；planner_test = 113） | 0 | 242 | 0 | 0 |
| B12 | 序 123–134（readonly_session_test…runtime_test） | 0 | 75 | 0 | 0 |
| B13 | 序 135–146（scalar_function_test…sort_test） | 0 | 172 | 0 | 0 |
| B14 | 序 147–158（sql_differential_test…system_table_test；system_table_test = 6） | 0 | 156 | 0 | 0 |
| B15 | 序 159–170（table_alias_resolution_test…version_chain_test；table_alias_resolution = 19、upsert = 33） | 0 | 163 | 0 | 0 |
| B16 | 序 171–182（view_test…write_type_conformance_test） | 0 | 98 | 0 | 0 |

- **批次目标配对（机械核实，判定依据）**：各批 `.out` 内 `Running` 行与 `test result:` 行逐一配对（awk 单步管道），实际切片与等分规则完全一致——B00=lib+main.rs；B01=序1–11（aggregate_extension 40、aggregate_output_shape 8、aggregate 21、alter_table 16、attach_session 11、auto_increment 6、btree_merge 10、btree_scale 5、btree_split 12、btree 10、busy_timeout 18）；B02=序12–22（1/11/7/5/4/9/11/6/9/6/2）；B03=序23–33（10/46/162+2ig/7/6/10/3/26/19/21/0）；B04=序34–44（17/14/8/8/19/16/3/6/11/9/8，decimal_blob=8）；B05=序45–55（14/5/26/8/10/14/6/3/6/11/6）；B06=序56–66（27/15/39/10/21/24/14/4/12/11/13）；B07=序67–77（12/10/5/7/8/3/12/7/3/1/5）；B08=序78–88（7/7/5/7/10/9/19/8/9/8/14）；B09=序89–99（4/16/5/15/1/1/3/4/5/11/9）；B10=序100–110（5/0/9/7/16/27/28/6/10/6/14）；B11=序111–122（11/17/7/4/planner 113/23/3/14/16/6/16/12）；B12=序123–134（15/6/6/3/3/4/3/5/2/9/16/3）；B13=序135–146（32/16/8/3/27/12/6/17/7/21/15/8）；B14=序147–158（10/9/21/12/8/6/5/25/46/6/2/system_table 6）；B15=序159–170（table_alias 19/6/12/7/21/17/1/14/11/upsert 33/19/3）；B16=序171–182（19/5/11/5/4/2/14/7/4/3/11/13）。
- 汇总：**17 批全部退出码 0、failed 全 0**；passed 合计 **2800**、failed **0**、ignored **3**；`test result:` 行合计 **184** = 183 目标（182 文件 + lib + bin）+ 1（B00 一批两行）——双口径：**183 个测试目标 / 184 条摘要行**。
- 覆盖对账：missing **0** / extra **0** / duplicate **0**——各批 `Running` 行合并恰为 182 文件各一次 + `unittests src/lib.rs` + `unittests src/main.rs`，与执行时清单 diff 为空；执行前后 `ls tests/*.rs | sort` diff 为空（清单未漂移）。
- ignored 归因（预期 2、实际 3，记录不判失败）：cli_test.rs 2 例 = 长期 `#[ignore]` 校准/诊断用例 `calibration_recovery_time`、`diagnostic_wal_parse`（与历次全量一致，B03 摘要 162 passed / 2 ignored）；第 3 例为 lib 单测 `storage::file_storage::tests::contiguous_dirty_page_write_measure`（B00）——由基点祖先提交 `99c98a9` 引入（`git merge-base --is-ancestor` 核实），属参考基线漂移，非本 change 足迹。
- 差额归因（M19 基线失效处理）：runbook 最近全量实例（2026-11-17 ms52）未记录 passed 总数且对本分支已陈旧，不作通过判据；以分支基点 `6e7884e` 逐文件计数归因——planner_test 107→113（+6）、aggregate_test 19→21（+2，004/006 各 +1）、upsert_test 32→33（+1，S17）、decimal_blob_test 8→8（0，断言改写）、table_alias_resolution_test 19→19（0，断言更新）、新增 auto_increment_test +6、新增 system_table_test +6，合计 **+21 用例**，与「本 change 测试足迹」一致。
- RTM 首测 GREEN（全量批实测）：aggregate_extension_test 40/0（R1）、planner_test 113/0（R2/R3/R4/R14）、decimal_blob_test 8/0（R5/R6）、auto_increment_test 6/0（R7/R8/R9）、system_table_test 6/0（R10/R11/R12）、aggregate_test 21/0（R13/R15）；R1–R15 的 15 个 First Test 函数名逐一 grep 在位。失败批处置：无（无一批复核）。

**T7-b S1–S29 逐行判定（28/29 通过；S23 阻塞）**

- 沿用行（18 行，来源与覆盖未变化依据经本轮 git 只读核对成立，不重跑）：
  - S1、S3（000/001-rework `3cce00b`）：`git log 3cce00b..HEAD -- src/parser/planner/aggregate.rs` 为空——OVER 两检查点（:152 聚合引用臂、:763 入口）其后零触碰。
  - S4（SERIAL）、S7（TEMP）、S9/S10（NON-INTEGER PK 门）（`3cce00b`）：`git diff 3cce00b..HEAD -- ddl_dml.rs` 全 diff 中 SERIAL/TEMPORARY/NON-INTEGER 关键字仅命中 001 新增的一条注释行（AUTOINCREMENT 门说明），三个拒绝臂行为行零触碰。
  - S5/S6（IDENTITY 两文案）、S28（计算列四形态）（005）：`git log 7d850c9..HEAD -- ddl_dml.rs` 为空——Generated 臂其后零触碰；文案逐字节在位（:1203/:1208/:1197/:1215）。**指针更正（非实质）**：Plan Context 台账写「005（`eddf506`）」——`eddf506` 实为 004 Review 提交（005 Act 起点前 HEAD），S28 判定证据的交付提交为 005 Act `7d850c9`；两锚点下「覆盖未变化」均成立。
  - S11/S12/S14/S15（001 `c47d5ed`）：`git diff --stat c47d5ed..HEAD -- src/executor/insert.rs src/executor/upsert.rs src/storage/data/table_manager.rs` 为空——分配/推进面其后零触碰；S14 校验顺序块（:1440–1500 区段）不在 `c47d5ed..HEAD` 仅有的两个 hunk（:1179–1221，005 Generated 臂）内，零触碰。
  - S27（dump→restore，`c47d5ed`）：`git log c4ff6b1..HEAD -- src/cli/lifecycle.rs` 为空，且 `git show c4ff6b1 -- src/cli/lifecycle.rs | grep -c create_table_sql` = 0（002 的 lifecycle 触碰仅在 `column_type_sql` 转发）——`create_table_sql` 渲染面其后零触碰，AUTOINCREMENT 渲染在位（:1054）。
  - S18/S19/S20（002 `eb3887c`，F1 修复后）：`git log eb3887c..HEAD -- src/executor/system_scan.rs src/storage/page_format/ src/pipeline.rs` 全为空——系统读面其后零触碰；`__tables` 七列含 auto_increment（system_scan.rs:51/:69）与 D8 修正注一致。
  - S26（004 `3d4f49d`）、S29 裸键/ALL/对照（006 `36aab42`）：`git log 36aab42..HEAD -- src/parser/planner/query.rs` 为空——守卫块其后零触碰；004 形态 1/2 的 group_by 为空 ⇒ 006 守卫 no-op（006 Review 已独立核实），消费/并存经同一 `build_query` 单点。
- 当轮行（真实入口 `target/debug/rtsql`，`cargo build --bin rtsql` 重建后——构建退出码 0 无代码警告；B00 批 `--bins` 已按同源编译二进制，构建复核为 0.13s up-to-date；逐条顺序执行，不并发）：
  - **S2 ✓**：one-shot `:memory:` 建表 3 行 + `SELECT a, COUNT(*) OVER () FROM t` → `Parse error: OVER (window function) is not supported for aggregate function 'COUNT'`、sqlstate 42601、EXIT=3、不返回行。
  - **S8 ✓**：`CREATE TEMP TABLE tmp(a INT)` → `Unsupported statement type: TEMPORARY TABLE` 0A000 EXIT=3；`CREATE TEMP VIEW v AS SELECT 1` → `Unsupported statement type: TEMPORARY VIEW` 0A000 EXIT=3。
  - **S13 ✓**：自增表 + `INSERT INTO t VALUES (NULL,'q')` + `SELECT id FROM t` → rows [[1]] EXIT=0。
  - **S16 ✓**：进程 1 stdin 会话 CREATE + `BEGIN`/INSERT/`ROLLBACK`（EXIT=0）；进程 2 INSERT + `SELECT id FROM t` → rows [[1]] EXIT=0（未提交分配值复用，表内不重复）。
  - **S17 ✓**：按 `tests/upsert_test.rs::upsert_null_pk_slot_allocates_before_arbitration` SQL 字面 one-shot 重放：DO NOTHING affected 0、COUNT [[1]]；DO UPDATE affected 1、COUNT [[1]]、`SELECT b WHERE code=1` = [["y"]]——与用例断言逐项一致，EXIT=0。
  - **S21 ✓**：`CREATE TABLE __tables(x INT)` → `reserved table name` EXIT=3；`INSERT INTO __tables VALUES(1)` → 42P01 TableNotFound EXIT=3；`SELECT COUNT(*) FROM __tables` → rows [[0]] EXIT=0。
  - **S22 ✓**：临时目录两库，stdin 会话 `ATTACH '<att>' AS att;` + `SELECT * FROM att.__tables` → `Table 'att.__tables' not found in attached database 'att'` 42P01 EXIT=3（v1 边界点名不静默）。**语法微调（非实质）**：CLI 无 `.attach` 元命令（`.help` 8 行与 `src/cli/session.rs` 核实），附加经 ATTACH SQL 语句（Plan Context Risks 预案授权的实际能力微调）。
  - **S23 ✗ 阻塞**：见阻塞交接。首跑即失败、`:memory:` 形态复现同结果（确定性，非偶发，不适用一次复核条款）。
  - **S24 ✓**：两进程两表插入均 EXIT=0；进程 2 `SELECT id FROM t ORDER BY id` = [[1],[2]]（标记跨重启保持、接续分配）。
  - **S25 当轮四子形态 ✓**（共享 set-up `t(a INT,b INT)` 3 行）：子查询源 / CTAS 源 / `CREATE VIEW v AS SELECT a FROM t HAVING COUNT(*) > 0` 均 `HAVING clause is not supported without aggregate functions` 42601 EXIT=3 不返回行；并存 `GROUP BY a HAVING …` 报 **GROUP BY** 文案 42601 EXIT=3（块内先序，与 006 用例形态④同面）。形态 1/2 沿用 004。
  - **S29 当轮四子形态 ✓**（共享同 set-up）：限定键 `GROUP BY t.b` / 子查询源 / CTAS 源 / `CREATE VIEW v2 AS SELECT b FROM t GROUP BY b` 均 `GROUP BY clause is not supported without aggregate functions` 42601 EXIT=3 不返回行。裸键/ALL/聚合对照沿用 006。
- **set-up 字面更正（非实质）**：S2/S25/S29 的 3 行 set-up 首次以 `(10,1),(10,2),(10,3)` 执行命中 `Duplicate key`（首列隐式键重复），按 proposal S29 行明示的行形状 `(1,10),(2,10),(3,10)` 更正后执行（判定列不变；006 对照 `[[10,3]]` 同源）。

**T7-c change 结构自检（A3：四项成立）**

1. `tasks.md` 与实际完成一致：Map 六实施 Iteration 的 Review Result 全部 `accepted`（000-initial `rework-required` → `001-rework.md` accepted；001/002/004/005/006 accepted），T1–T10 全部有 Iteration 归属且所属 Iteration accepted（T7 = 本 Iteration，进行中）；RTM R1–R15 的 15 个 First Test 函数逐一 grep 在位且在全量批 GREEN（计数见 T7-a 节）。
2. `design.md` 与已实现行为一致：D1 OVER 两检查点（aggregate.rs:152/:763）；D2 SERIAL（ddl_dml.rs:1121）+ IDENTITY 两文案（:1203/:1208）；D3 TEMPORARY TABLE（:1353，mod.rs:529/538 传参）；D4 decimal_blob 合同改写（R5/R6 首测在位）；D5 AUTOINCREMENT 臂（:1491）；D6 catalog 尾段（catalog.rs:129/:1321/:1359/:1608–1633）+ `create_table_sql` 渲染（lifecycle.rs:1054）；D7 计数器 `Arc<Mutex<AutoIncrementCounter>>` 惰性推导（table_manager.rs:454/:478/:517）；D8 两接缝 + SystemScanExecutor（pipeline.rs:2987–2995/:4625 区、system_scan.rs 在位、`__tables` 七列含 auto_increment）+ 渲染单源转发（tuple.rs:76 注释、lifecycle.rs:1095）；D9 HAVING 守卫（query.rs:2503）；D10 generation_expr 判别（ddl_dml.rs:1184–1215）；D11 GROUP BY 守卫先于 HAVING（query.rs:2493 < :2503）+ `validate_group_by_qualifiers` 全仓 grep 零匹配（孤儿与注释已删）。含 D8 修正注（七列增补）与 D11 注释推翻处置的落地。
3. Iteration 与 Cycle 文件齐全：`iterations/` 七目录——000 含 `000-initial.md`（Act Response `blocked`，被其 rework 取代）+ `001-rework.md`（`reported`），001/002/004/005/006 各一 Cycle（`ready` + `reported`），003 本 Cycle（`ready` + 本 Response）；Act Response `Status` / Plan Review `Review Result` 字段与流程状态一致。
4. `Review Result` 与流程状态一致：终态 `accepted` ×6 + `rework-required` ×1（000-initial，对应 rework 链）；唯一 `pending` = 本 Cycle 的 Plan Review（完成前流程内状态，不属不一致）；无其他 `pending` 遗留。

**与计划的偏差（全部非实质）**

1. S2/S25/S29 set-up 字面更正（见上）；2. S22 经 ATTACH SQL 语句执行（CLI 无 `.attach` 元命令，Risks 预案授权）；3. S28 沿用来源指针 `eddf506` → 实证提交 `7d850c9`（两锚点下覆盖未变化均成立）；4. ignored 实际 3 vs 预期 2（第 3 例为基点祖先引入的 lib 测量用例，按 Plan Context 预案记录归因不判失败）；5. 执行纪律说明：批次驱动为串行编排脚本（/tmp 下，非仓库文件）——每批仍是独立 cargo 调用、批内 `--test-threads=1`、批间串行，判定只读 cargo 退出码与原生摘要行（grep 单步管道），无判定层/身份机制；6. 执行 slip 披露：两次 `cargo build --bin rtsql` 因 shell 默认 cwd 误在主仓库 `/home/daivy/projects/RTsql` 执行——仅写入该库 gitignored 的 `target/` 构建缓存，零源码/文档影响，随后已以显式路径在 change worktree 完成构建。

**验证命令与实际结果（摘要）**

- 全量批：`cargo test [--lib --bins | --test <f1> …] -- --test-threads=1` ×17 批，退出码全 0，摘要行 failed 全 0（批次配对与计数见 T7-a 节）。
- 对账：`ls tests/*.rs | sort`（前后 diff 空）+ 各批 `Running`/`test result:` awk 配对（0/0/0）。
- CLI：`target/debug/rtsql` one-shot 与 stdin 会话逐条执行，退出码与 JSON 输出见 T7-b 节（S23 除外全过）。
- `cargo build --bin rtsql`（worktree，显式路径）：退出码 0，无代码警告。

**Persisted Evidence**：none（按 Plan Context Mode: none；批次表与判定记录在 Act Response，不建 evidence 目录；阻塞现场可低成本复现——三条命令见阻塞交接）。

**Experience Candidates**

- Issue 候选（当前 change 范围内、随 G2 路径登记）：**AUTOINCREMENT 计数器在「显式 i64::MAX 为首个显式插入」时未置耗尽，后续分配错误地复用派生值 1**——`src/storage/data/table_manager.rs::auto_increment_advance` Unseeded 分支：写行前派生（空树 ⇒ Some(1)）+ `explicit.checked_add(1)` 溢出时 `map_or` 回退派生值，未按同函数 Ready 分支与 doc 注释（「`explicit + 1` 溢出即耗尽」）置 `Exhausted`。违反 proposal S23（R8：点名错误、分配失败、语句零副作用）与 design D7 显式值采纳合同；附加重启不一致（新进程推导 Exhausted 报错 vs 原进程继续分配）。证据：本 Response 阻塞交接三条 CLI 实测 + 单元对照（`autoincrement_counter_overflow_is_named_error` MAX-1 路径 GREEN，缺陷路径未被单元覆盖）。普通验证失败不计；本条为有证据的实质缺陷候选，登记与关闭由 recorder/用户指令执行。

**未解决问题**

- S23 行未通过，Iteration 003 / 本 Cycle 不能声明完成；全量批与结构自检结论不受影响（T7-a、T7-c 证据独立成立），但收尾稳定结果「一次达成」被 S23 阻断。等待用户按 goal G2 路径裁定（登记 Issue → 增补 Iteration 修复 → 重跑 S23 与受影响回归批）。（已由下方阻塞恢复收口。）

**阻塞恢复（2026-11-30，Iteration 007 Review `accepted`（`998fb20`）后按 003 Review Follow-up Decision 后继条件恢复本 Cycle）**

- **恢复依据（用户指令）**：goal「开始规划实施当前规划的第一个ms……对中途发现的 iss 登记后在当前 change 增补 iter 解决」经 autopilot 转达；恢复范围严格限本文件 Plan Review Follow-up Decision 的后继条件：重跑 S23 行（CLI 文件库两进程，台账判定列不变）+ 受影响回归批（范围 = `--lib` + auto_increment_test + upsert_test + executor_test），不重跑全量。用户已解决阻塞并要求继续，按 act › 恢复阻塞 执行：保留原阻塞交接（上，不删改），追加本段。
- **阻塞原因闭环**：原阻塞缺陷已由 experience-recorder 登记为 **ISS57**（master `4e3b623`），经增补 Iteration 007 修复——提交 `3dae56d`：`src/storage/data/table_manager.rs` `auto_increment_advance` Unseeded 回落分支 `map_or` 展开 match，`explicit.checked_add(1)` 为 `None`（显式 `i64::MAX`）时置 `Exhausted` 并返回（与既有 derived-None 臂同构），先行测试 `tests/auto_increment_test.rs::explicit_max_first_insert_exhausts_counter` RED→GREEN（auto_increment_test 7/0，既有 6 用例断言零改动）；007 Plan Review 终态 `accepted`（`998fb20`），后继条件即刻生效。重启分叉次生面（原阻塞交接第 5 点）随同一修复消除。
- **S23 行重跑（当轮实际运行，判定列不变）**：环境——阻塞时点 worktree 二进制早于修复提交，先于本 worktree 重建 `cargo build --bin rtsql`（退出码 0，无代码警告；重建非源码变更）；库文件 `/tmp/ms61_cli_s23_recover` 新建（`rtsql new` EXIT=0）。逐项观察：
  1. **进程 1**（stdin 会话三语句：`CREATE TABLE t (id INTEGER PRIMARY KEY AUTOINCREMENT, b TEXT);` / `INSERT INTO t VALUES (9223372036854775807,'x');` / `INSERT INTO t(b) VALUES('y');`）→ 前两条 stdout `{"affected_rows":0}`、`{"affected_rows":1}`；第三条 stderr `{"error":"statement 3 failed: Execution error: AUTOINCREMENT counter overflow for table 't'; statement: INSERT INTO t (b) VALUES ('y'); previous statement(s) were committed"}`，进程 **EXIT=3**。判定列「第三条报 `AUTOINCREMENT counter overflow for table 't'`、EXIT=3、前两条已提交」逐项成立。
  2. **进程 2**（新进程开同一文件库）`SELECT COUNT(*) FROM t` → `{"columns":["count_star"],"rows":[[1]]}` **EXIT=0**——判定列 [[1]] 成立；`SELECT id, b FROM t ORDER BY id` → `{"rows":[[9223372036854775807,"x"]]}` EXIT=0——语句零副作用（越界分配未写行）、无回绕负值行。
  3. **reopen 点名一致性**（后继条件新增项，与 007 用例断言⑤同面）：又一新进程 `INSERT INTO t(b) VALUES('z')` → 同点名 `AUTOINCREMENT counter overflow for table 't'` **EXIT=3**——重启前后一致。
  - **S23 行改判 ✓ 通过**：首跑失败即 ISS57 缺陷形态（三条全成功 EXIT=0、越界分配写行 id=1、进程 2 COUNT=[[2]]），修复后本判定列全项成立，台账判定列未变。T7-b 29/29 行通过，A2 阻塞项解除。
- **受影响回归批（沿用 007 结论，不重跑）**：沿 007 Act Response（`3dae56d` 验证段，007 Review 已核对沿用）同命令当次运行结论——`cargo test --lib --test auto_increment_test --test upsert_test --test executor_test -- --test-threads=1` 退出码 0：lib `560 passed; 0 failed; 1 ignored`（ignored = 基线漂移 `contiguous_dirty_page_write_measure`，T7-a 台账已归因非本 change 足迹）、auto_increment_test `7 passed; 0 failed`、executor_test `39 passed; 0 failed`、upsert_test `33 passed; 0 failed`。**沿用依据**：该结论产生后分支仅 `998fb20` 一个提交（007 Plan Review，`git diff --stat 3dae56d..HEAD` 仅 007 Cycle 文件 +41 行文档），`git log 3dae56d..HEAD -- src/ tests/` 为空——覆盖未变化（公共规则›验证）；本恢复自身零代码/测试改动。不重跑全量按后继条件（缺陷路径在全量套件无既有覆盖，T7-a 其余结论沿用）。
- **恢复后 Gate**：S23 行 Gate 4 通过（上 1–3 当次真实运行）；受影响批 Gate 4 以沿用结论满足；Gate 3 自检无新发现——本轮唯一写入 = 本文件 Act Response 区域（Status 行 + 本段），`src/`、`tests/` 零改动。T7-a、T7-c 结论不受影响继续有效。
- **Status 流转**：`blocked` → `reported`（原阻塞交接保留于上；本段 + 原各段构成最新完整快照，交 Plan Review 终审 A2）。

## Plan Review

- Review Result: accepted

**终审（阻塞恢复后终审 A2，2026-11-30，HEAD `f547ca7`）**

本 Review 为 003 / Cycle 000 的最新完整终审，覆盖此前阻塞态 Review（提交 `9f72b49`：偏差分类=新证据、根因 Confirmed、Acceptance Gaps=A2、Follow-up Decision 后继条件——该 Review 全文保留于 git 历史 `9f72b49`，其处置已由本终审取代）；Plan Context 未触碰（不可改写），Act Response 区域由 Act 阻塞恢复（`f547ca7`）覆盖为最新完整快照。

**独立检查（本 Review 于 HEAD `f547ca7` 只读执行，未重复运行已通过的验证）**

1. `f547ca7` 全量 diff 独立阅读（唯一文件 = 本 Cycle 文件，+15/−2，三个 hunk 全部位于 Act Response 区域）：① 原阻塞交接段（2026-11-29，HEAD `6857ee3`）逐字保留未删改；② 变更仅 `Status: blocked` → `Status: reported`、未解决问题行补「（已由下方阻塞恢复收口。）」注、追加阻塞恢复段——Plan Review 区域零触碰。
2. 阻塞恢复段与事实链逐点核对一致：ISS57 登记（master `4e3b623`，主仓库 `.agents/issues/ISS57-autoincrement-explicit-max-first-insert-not-exhausted.md`，独立 `git log master -- .agents/issues/` 核实）→ 修复提交 `3dae56d`（`src/storage/data/table_manager.rs` 单函数单分支 + `tests/auto_increment_test.rs` 新用例，独立 `git show --stat` 核实 3 文件 +107/−5）→ 007 Review 终态 accepted（`998fb20`，007 文件 `Review Result: accepted` 独立 grep 在位）→ S23 行改判通过。四环全部成立。
3. S23 重跑观察能自证：恢复段三项观察（进程 1 第三条 stderr 点名 `AUTOINCREMENT counter overflow for table 't'` 且 `previous statement(s) were committed`、进程 **EXIT=3**；进程 2 `COUNT(*)` = **[[1]]**、全表 `[[9223372036854775807,"x"]]`——**零副作用**、无负回绕行；reopen 后新进程同点名溢出 EXIT=3）与本文件 Plan Context 台账 S23 判定列（`:93`：第三条报点名错误、EXIT=3、前两条已提交；进程 2 rows [[1]] 无回绕负值行）逐项对应，实际 stdout/stderr/退出码原文在文，判定列未变。T7-b 29/29。
4. 受影响批沿用依据独立核实：`git log 3dae56d..HEAD -- src/ tests/` 为空（本 Review 自行运行，输出空）；`git diff --stat 3dae56d..HEAD` 仅 003/007 两个 Cycle 文档文件（007 +41、003 +15/−2，零代码/测试）——007 批结论（`3dae56d` 修复后产生：lib 560/0/1、auto_increment 7/0、executor 39/0、upsert 33/0，`998fb20` Review 已核对）覆盖未变化，按公共规则›验证 沿用成立。不重跑全量按 `9f72b49` Follow-up Decision 既定分级（缺陷路径全量无既有覆盖，修复受影响面已由 3dae56d 批覆盖）。
5. 后继条件执行符合：重跑范围未扩大（S23 行 + 受影响批 `--lib`/auto_increment/upsert/executor，无全量、无新增目标）；原阻塞交接保留。受影响批以「沿用 007 结论」而非当轮重跑执行——非 Act 偏离：该条件作于 007 执行前（当时修复后批结论尚不存在），`998fb20` 后结论已存在且覆盖未变化，公共规则›验证 禁止重复运行已通过的验证、产生后覆盖未变化的结论直接沿用；范围实质收窄、结论等价，有利方向非实质、非阻塞。

**Findings（终审）**

- 阻塞态 Review 的「新证据」分类维持不变；阻塞恢复无新增实质偏差（上 5 为执行方式说明，非实质）。
- 新增 Minor finding 无；范围外 Issue 候选无——ISS57 本体已随 Iteration 007 修复并经本终审随 A2 闭合闭环；ISS57 条目关闭由 recorder 按用户指令执行，不属本 Review 结论与收尾前置。

**Acceptance**

- A1（T7-a）成立（沿用，来源与覆盖依据）：17 批全部退出码 0、合计 passed 2800 / failed 0 / ignored 3、覆盖对账 0/0/0、差额归因 +21 与本 change 测试足迹一致——来源 `bb025ab` Act Response T7-a 节，`9f72b49` Review 独立核对后判定成立；修复后受影响面（table_manager.rs + auto_increment_test）由 `3dae56d` 受影响批覆盖（计数见上 4，沿用）；缺陷路径全量无既有覆盖，其余目标结论不因修复失效。
- A2（T7-b）成立：S1–S29 台账 29/29 行通过——28 行结论沿用（`bb025ab`，18 沿用行的来源与覆盖未变化依据经 Act 与 `9f72b49` Review 双重核对），S23 行经修复后当轮重跑全项成立（`f547ca7` 阻塞恢复段，本 Review 上 3 独立核对）。
- A3（T7-c）成立（沿用并终审复核）：结构四项在终审时点仍然成立——`iterations/` 八目录 Cycle 文件齐全；`tasks.md` T1–T11 全部有 accepted Iteration 归属（T1–T4→000、T5→001、T6→002、T8→004、T9→005、T10→006、T11→007、T7→003）；RTM R1–R16 First Test 在位且 GREEN（R16 单元 GREEN 见 `3dae56d` 批，其 CLI GREEN 判定由 S23 重跑承担——已达成）；`Review Result` 终态落定后无 pending 遗留（终态：accepted ×8 含本终审 + rework-required ×1（000-initial，对应 rework 链））。

**Acceptance Gaps**

- 无。A2 阻塞项（原唯一 gap）闭合；A1、A3 成立；无未决实质问题。

**收尾条件**

- Iteration 000/001/002/003/004/005/006/007 全部完成：000（000-initial rework-required → 001-rework accepted）、001、002、004、005、006、007 各 Cycle accepted，003 本 Cycle 经本终审 accepted。
- change 全部任务完成：T1–T11 全部落地且归属 Iteration 全部 accepted；RTM R1–R16 全覆盖、无 Missing、无未批准 Simplified。
- `src/` 与 `tests/` 最终态 = `3dae56d`（此后分支仅文档提交：`998fb20`、`f547ca7` 及本 Review 提交）。
- 满足 docs-maintainer 收尾条件：最终 Review Result 为 `accepted`，change 收尾（状态同步、`git rm -r` + `--no-ff` merge 回主分支）由 docs-maintainer 按用户指令执行；ISS57 条目关闭由 recorder 按用户指令执行。

**Next Cycle**

- None（本 Iteration 无同目录后继 Cycle；本 Cycle 冻结，公共规则›Iteration 与 Cycle 线程）。

**Next Iteration**

- None（003 为 Map 最后 Iteration；本 Iteration 完成，change 全部 Iteration 完成，无后继展开）。
