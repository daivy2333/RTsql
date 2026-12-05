# 没有库模式的 dump/restore 入口——依赖方 ewf 的往返入口无法经库接口实现（依赖方能力需求，非本仓行为缺陷）

- Status: closed
- Filed: 2026-12-05
- Source: 依赖方项目 ewf（`/home/daivy/projects/ewf-cli`）的能力需求登记。登记依据：用户指令 2026-12-05（原话：「对于库接口的iss，你直接去那个仓库提iss吧，我会处理的」）+ ewf 项目规范 `M03-rtsql-capability-requests.md`。需求来源：ewf 里程碑 MS01 把 `dump`/`restore` 往返入口列入范围，ewf 规划时的实现调查发现库接口调不到（`/home/daivy/projects/ewf-cli/.agents/changes/ms01-workflow-definition-and-truth-store/proposal.md`「已决项 D1」，在分支 `changes/ms01-workflow-definition-and-truth-store` 上）。本条是能力缺失登记，不是本仓已有行为的缺陷指控。
- Environment: Linux x86_64（WSL2，内核 6.18.40.1-microsoft-standard-WSL2）。证据代码 revision：master `87434ec`（登记时 HEAD，`src/` 与 `Cargo.toml` 无未提交改动）；RTsql 0.2.0；rustc 1.99.1、cargo 1.99.1；sqlparser 0.44。调用方形态：path 依赖加 `default-features = false`。实跑过一项：`cargo check --lib --no-default-features`。没有实跑 `dump` 与 `restore`，两者的行为来自源码阅读。

## 缺陷描述

预期（依赖方需求）：ewf 以库模式嵌入 RTsql，需要在自己的命令里提供 `dump`/`restore` 往返入口，行为与 CLI 的 `rtsql dump`、`rtsql restore` 一致。`dump` 逐用户表输出 DDL 与全部 `INSERT` 语句；`restore` 把这段 SQL 文本导入一个空库。ewf 侧的约束使它没有别的路径：ewf 项目规范 M03 禁止在 ewf 侧重写数据库特性，M04 规定不通过 CLI 一次性调用 `rtsql`。

实际：`dump`（`src/cli/lifecycle.rs:606`）与 `restore`（`src/cli/lifecycle.rs:800`）是 `pub(super)` 异步函数，只在 `cli` 模块内可见。`cli` 模块由 `src/lib.rs:3-4` 的 `#[cfg(feature = "cli")]` 门控。`Database` 的公开方法（`src/database.rs:548-2118`）里没有 `dump`、`restore` 或同义的导出导入方法。

可达性：库使用者的两条路径都调不到。关闭 `cli` feature 时模块不编译；开启 `cli` feature 时模块存在，但 `lifecycle` 的函数对 crate 外不可见。经 `src/pipeline.rs` 的公开函数 `parse_stage`、`plan_stage`、`execute_stage`（`:148`、`:200`、`:454`）可以自己拼出 restore 的循环。`dump` 则依赖 `cli` 模块内部的渲染：DDL 生成 `create_table_sql` 是 `pub(crate)`（`src/cli/lifecycle.rs:1212`），行读取 `select_all_rows`（`:710`）与字面量渲染 `sql_literal`（`:762`）、`typed_datetime_literal`（`:784`）是私有函数，库使用者只能重写。

根因：Confirmed（代码结构）。`dump` 与 `restore` 自实现起就是 CLI 子命令，渲染与编排留在 `cli` 模块，没有上移到库面。

严重度（对依赖方）：中。ewf 没有应用层规避方式，只能把入口移出当前变更，等本条交付。

## 影响

当前：None——ewf 尚未实现，无故障。ewf 已把 `dump`/`restore` 入口移出 MS01 的第一个变更（用户 2026-12-05 决定，ewf 提案 D1-a）。

潜在（Inferred）：ewf 路线里有两处依赖这两个入口，在本条交付前无法实现。一处是 MS01 的往返入口。另一处是 MS08 产物导出，它把 `dump`/`restore` 往返作为导出正确性依据（`/home/daivy/projects/ewf-cli/.agents/docs/milestones/MS08-artifact-export.md` 的 Scope）。

## 事件记录

None。需求在 ewf 的实现调查中发现，未引发故障。

## 处置

待用户处置（用户 2026-12-05 表示会在本仓处理）。ewf 侧当前规避方式：MS01 不含该入口，验证依据改用 `check` 与 `backup_to` 行数比对，不阻塞 ewf MS01 的其余实施。本条交付后，ewf 另建变更补齐入口，仍归属 ewf MS01。

库面入口的形态由本仓的 plan 决定。依赖方对可观察行为的要求只有与 CLI 一致。

相邻条目（不是重复）：`I101-quiesced-backup.md`（lib 备份 API 与 README 备份说明的方向）、`I067-repl-and-meta-commands.md`（REPL `.dump` 元命令的未承诺候选）。

编号说明：顺延编号 ISS72（登记时 `.agents/issues/` 已有 ISS64–ISS71；git 历史里删除过的最大编号为 ISS63；分支 `changes/2026-12-04-ms66-non-int-key-encoding` 上的最大编号也是 ISS71）。

- 2026-12-05 closed，fixed → change `2026-12-04-ms66-non-int-key-encoding`（收尾合并 `4e82aaf`；目录全文在该合并提交第二父，取回法 `git show cb4d7eb:.agents/changes/2026-12-04-ms66-non-int-key-encoding/<path>`，`cb4d7eb` = 删除提交 `d0fb35f` 的父）：库面入口由该 change Iteration 004 T16/T17 交付（Act `a24544f`）——导出渲染与 restore 重放下沉到不受 feature 门控的新核心模块 `src/dump_restore.rs`（`DumpOutput { sql, warnings }`），`Database::dump_sql`（`src/database.rs:1624`）与 `Database::restore_sql`（`src/database.rs:1637`）按 A6/A9 错误面暴露；CLI 的 `dump`/`restore`/`schema` 与交互会话 `.schema` 改转调同一实现，stdout、stderr 告警、错误文案与退出码逐字节不变（转调语义不变）；`cargo check --no-default-features --lib --tests` exit 0、关闭组合库面测试 5 passed（S24）。
- 核验（2026-12-05，master `4e82aaf`）：grep 确认两委托方法在场；锁定测试 `tests/library_dump_restore_test.rs` 7 用例在案（含库↔CLI 逐字节对照 `library_dump_matches_cli_dump_byte_for_byte`、断链告警对照、非空目标拒绝）。验证结论沿用 Iteration 004 Act Response（默认组合 library 7 + cli_test 162/2 ignored + legacy 16 + schema_persistence 10 全绿；合并后覆盖未变化，不重跑）。本条原文的 ewf 后续安排不变：ewf 侧补入口实现仍归 ewf MS01。

## 证据

- 行为来源：`.agents/docs/SNAPSHOT.md:32`（生命周期子命令含 `dump`、`restore`）、`:81`（`src/cli/` 模块边界：`create_table_sql`、restore 的空库前置）。
- 代码位置：`src/lib.rs:3-4`、`src/cli/mod.rs:5`、`src/cli/lifecycle.rs:606`、`:710`、`:762`、`:784`、`:800`、`:885`、`:1212`、`src/database.rs:548-2118`、`src/pipeline.rs:148`、`:200`、`:454`、`Cargo.toml:33-34`。
- 需求正文：`/home/daivy/projects/ewf-cli/.agents/changes/ms01-workflow-definition-and-truth-store/proposal.md`「已决项 D1」（在分支 `changes/ms01-workflow-definition-and-truth-store` 上）；同目录 `design.md`「实现事实 › RTsql」；`/home/daivy/projects/ewf-cli/.agents/memory/project-model/M03-rtsql-capability-requests.md` 与 `M04-ewf-implementation-form-and-rtsql-dependency.md`。
- 查重：`grep -rli 'dump\|restore' .agents/docs .agents/memory .agents/issues` 命中 SNAPSHOT、tasks、MS65、MS66、I067、I101，均不是库面 `dump`/`restore` 方向；`.agents/issues/` 无同主题条目。
- 实跑：2026-12-05 在本仓执行 `cargo check --lib --no-default-features`，7.64 s 通过。
- 未确认项：库面入口的签名形态（`Database` 方法或独立函数、输出到字符串或写入器、输入是否接受读入器）未评估。CLI 现行语义（视图不进 dump、数据链不完整时告警后继续导出、restore 逐条自动提交且失败即停）在库面是否原样保留，未评估。`dump` 与 `restore` 未实跑。
