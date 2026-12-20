# Lean 工作区依赖获取与构建

- Status: active
- Last validated: 2026-12-20
- Environment: Linux x86_64（WSL2 6.18.40.1）、Lean 4.37.1 / Lake 5.0.0（`/home/daivy/.elan/bin`）、`formal/` Lean 4 工作区（`leanprover/lean4:v4.37.1`、Mathlib `rev = "v4.37.1"` 锁定 commit `58f6e1abecd1dd1ec62c854c5c1d0aa266502bcf` 及全部传递依赖精确 commit）、32 逻辑处理器 / 7GB 内存
- Source: change `2026-12-20-lean-formal-verification` Iteration 001 / Cycle 000 Act Response（T2/T3，Plan Review `accepted`）与 Iteration 002 / Cycle 000 Act Response（MS83 四目标局部构建，Plan Review `accepted`）；工作区分支 `changes/2026-12-20-lean-formal-verification`，提交 `5d42115`、`f0bb985`

## 适用范围

- RTsql 的 `formal/` Lean 4 工作区（Lean 4.37.1 + Mathlib v4.37.1 精确锁定）的依赖获取、预编译缓存复用、局部目标构建（`Formal.Shared.<Name>`、`Formal.<Module>`）、完整 `lake build` 与导出定理可信性（`#print axioms`）复核。
- 不适用：Rust 侧回归验证（沿用 `.agents/runbooks/m19-batched-full-regression.md` 的分批配方，本 Runbook 只引用不重复）；从 Mathlib 源码编译（禁止）；修改工具链或 manifest（属全量验证，须按完整构建纪律重新评估并取全量锁）。
- 已知边界：`formal/` 工作区当前只存在于 change 分支 `changes/2026-12-20-lean-formal-verification`（提交 `5d42115`、`f0bb985`），尚未合并进 master；本 Runbook 在工作区合并进 master 后即可按上述步骤直接使用。完整 `lake build` 在 Iteration 001/002 尚未执行（留 MS97 收口时在仓库级锁下首次验证），本 Runbook 只给出其前置条件与命令，不写成已验证的全量通过结论。

## 前置条件

- elan 已安装且 `leanprover/lean4:v4.37.1` 工具链就绪：实测位于 `/home/daivy/.elan/bin`，`lean --version` 为 Lean 4.37.1、`lake --version` 为 Lake 5.0.0；`formal/lean-toolchain` 固定 `leanprover/lean4:v4.37.1`，`formal/lakefile.toml` 锁定 Mathlib `rev = "v4.37.1"`，`formal/lake-manifest.json` 锁定 Mathlib commit `58f6e1abecd1dd1ec62c854c5c1d0aa266502bcf` 与全部传递依赖精确 commit。
- 网络：首次获取依赖需可达 github.com 与 release.lean-lang.org；预编译缓存就位后可离线复用（不重新下载）。
- 磁盘余量：实测占用 `formal/.lake` 约 7.7G、`~/.cache/mathlib` 约 0.5G（489M）；可用空间不足该量级时停止，不得降级为从源码编译 Mathlib。
- 内存余量：实测峰值约 1.2G（`lake update` 的 Maximum resident set size 1,171,064 KB）；本机 7G 内存，禁止从源码编译 Mathlib。
- 质量选项在 `formal/lakefile.toml` 生效：`[leanOptions]` 含 `autoImplicit = false`、`warningAsError = true`、`warn.sorry = true`；`weakLeanArgs = ["-j", "1"]`。
- 工作区存在：在仓库中执行 `cd formal`；若目录不存在，说明当前分支不含 `formal/` 或工作区尚未合并，停止。

## 操作步骤

以下命令均在 `formal/` 目录内执行；命令逐条独立执行，缓存获取不与任何构建并发。

1. 进入工作区：

```bash
cd formal
```

2. 获取依赖与生成锁定清单：

```bash
lake update
```

   首次运行会触发 Mathlib 的 post-update hook，自动下载并解压预编译缓存（实测 9211 个文件、232s、峰值 RSS 1,171,064 KB）；同时生成/更新 `formal/lake-manifest.json`。检查 `lake-manifest.json` 仍将 Mathlib 锁定在 `rev = "58f6e1abecd1dd1ec62c854c5c1d0aa266502bcf"`（`inputRev = "v4.37.1"`）且全部传递依赖均为精确 40 位 commit；`.lake/` 不纳入版本控制（由 `formal/.gitignore` 忽略）。

3. 幂等确认/补齐预编译缓存：

```bash
lake exe cache get
```

   缓存已就绪时实测 5.37s、退出 0，输出 `No files to download` / `Already decompressed 9211 file(s)`；可重复运行补齐缺失缓存，不修改 manifest。强制重下用 `lake exe cache get!`（见「失败处理」）。

4. 局部目标构建（一次一条命令、一次只构建一个目标）：

```bash
lake build Formal.Shared.Value
lake build Formal.Result
```

   按依赖拓扑顺序串行执行（Shared 层：`Basic → Codec → Value → Sql3VL → Bag → StateMachine`；模块目标按 `formal/README.md` 的映射表选择）。实测六个 Shared 目标首次 GREEN 各 0.66–1.62s、峰值 RSS 674,116–688,076 KB；MS83 四目标（`Formal.Result`、`Formal.TableStats`、`Formal.Diagnostics`、`Formal.Cli`）逐目标单独执行退出 0；重复构建为 up-to-date，不重新下载、不触发 Mathlib 源码编译。完整目标与映射见 `formal/README.md`。

5. 并行纪律（单目标串行）：

   Lake 5.0.0 无 job 并发上限选项（已从 `lake --help`/`lake build --help` 与 Lake 工具链源码查证：`BuildConfig` 无 jobs 字段，`Job.async` 无并发队列上限）；`weakLeanArgs = ["-j", "1"]` 只限制单个 `lean` 子进程内部线程。项目的并行度 1 通过「一次只运行一个局部目标」落实：不把多个目标放进同一次 `lake build` 调用，不并发运行缓存获取与构建。

6. 完整构建（全量验证，尚未在本 change 执行）：

```bash
# 在 formal/ 内先取仓库级排他锁，再执行无目标 lake build（默认目标 Formal）
flock "$(git rev-parse --git-common-dir)/full-test.lock" lake build
```

   前置条件：所有局部目标已单独通过；磁盘/内存满足上述余量；无其他构建或缓存获取在运行。锁位于 `<git-common-dir>/full-test.lock`，使用操作系统排他锁，持有进程退出时自动释放（锁文件存在不代表被持有）；锁被占用时等待至锁释放或用户取消，不启动第二个全量；无法加锁时按停止条件报告。完整 `lake build` 属全量验证，不得与 Rust 全量或其它 worktree 的全量并发。

7. 可信性复核（`#print axioms`）：

   `lake env lean` 不加载 Lake 的 `leanOptions`，单文件检查必须显式传 `-j 1 -DautoImplicit=false -DwarningAsError=true`，且依赖模块已构建。示例：

```bash
printf 'import Formal.Shared.Value\n#print axioms Formal.Shared.Value.value_eq_trans_of_noNaN\n' | \
  lake env lean -j 1 -DautoImplicit=false -DwarningAsError=true --stdin
```

   对目标导出的定理逐条执行 `#print axioms <定理名>`；只接受无公理或 `{propext, Classical.choice, Quot.sound}` 子集。出现 `sorryAx`、`native_decide` 生成公理、自定义 `axiom` 或其他公理即失败。

8. Rust 侧回归：按 `.agents/runbooks/m19-batched-full-regression.md` 的分批配方执行（每批 `--test-threads=1`、批间串行），本 Runbook 不重复其步骤。

## 验证

- 成功判据：只读原生命令退出码与输出，不新增脚本、判定层或包装。`lake update`、`lake exe cache get` 退出码 0；局部 `lake build <目标>` 退出码 0 且无 warning/error（`warningAsError = true` 下警告即失败）；完整 `lake build` 退出码 0。
- `sorry` 门：`warningAsError = true` + `warn.sorry = true` 下，含 `sorry`/`admit` 的声明必须以非零退出失败并输出 `declaration uses 'sorry'`。实测 `lake build Formal` 对 `sorry` 与 `admit` 探针均退出 1、输出 `error: Formal.lean:2:8: declaration uses 'sorry'`；`printf 'theorem stdin_sorry : True := by sorry\n' | lake env lean -j 1 -DautoImplicit=false -DwarningAsError=true --stdin` 退出 1、输出 `<stdin>:1:8: error: declaration uses 'sorry'`。未声明标识符在 `autoImplicit = false` 下退出 1 并报告 `Unknown identifier`。
- `#print axioms`：导出定理只允许无公理或 `{propext, Classical.choice, Quot.sound}` 子集。实测 MS82 六 Shared 目标 84 个导出定理全部通过（如 `Formal.Shared.byteOfBool_injective` → `[propext]`、`Formal.Shared.StateMachine.run_nil` → 无公理、`Formal.Shared.Bag.dedupBy_equiv_mem` → `[propext, Classical.choice, Quot.sound]`）；MS83 四目标 33 个导出定理同样全部通过。
- 缓存目录大小与耗时记录（2026-12-20 现场实测）：`lake update` 耗时 232s、峰值 RSS 1,171,064 KB，`du -sh formal/.lake` = 7.7G、`du -sh ~/.cache/mathlib` = 489M；`lake exe cache get` 耗时 5.37s、峰值 RSS 691,244 KB、输出 `No files to download` / `Already decompressed 9211 file(s)`；`lake build Formal` 首跑 0.63s、峰值 RSS 693,640 KB；重复 `lake build <目标>` 为 up-to-date，无下载、无 Mathlib 源码编译。
- 范围限制：已实测项为 `lake update`、`lake exe cache get`、六 Shared 目标与 MS83 四目标的单目标局部构建、质量门探针与公理审计；完整 `lake build` 尚未执行，待 MS97 在锁下首次验证。

## 失败处理

- 缓存损坏或依赖源码不完整：在 `formal/` 内执行 `lake clean`，或删除 `formal/.lake` 后重新执行 `lake update` 与 `lake exe cache get`（重建需联网可达 github.com 与 release.lean-lang.org）。
- 需要强制重下缓存：使用 Mathlib 原生命令 `lake exe cache get!`。
- 磁盘或内存不足：停止，不得降级为从源码编译 Mathlib，也不临时提高并发；记录 `df -h`、`du -sh formal/.lake ~/.cache/mathlib` 与内存现场。
- `lake update`/`lake exe cache get` 非零，或 manifest 未精确锁定 Mathlib/传递依赖 commit：停止排查网络、端点与磁盘，不擅自修改工具链或 manifest；同一验证点连续失败 3 次或同一问题修复 3 次未解决按公共规则停止。
- 局部构建出现 `declaration uses 'sorry'` 或其他被提升为 error 的 warning：补全证明或修正声明；不得改用 `lake env lean` 绕过 `leanOptions` 或弱化定理陈述。
- `#print axioms` 出现允许集合之外的公理（`sorryAx`、`native_decide` 生成公理、自定义 `axiom`）：判定为不可接受，停止并修复。
- `lake env lean` 单文件检查报 `Unknown identifier`：确认已显式传 `-DautoImplicit=false -DwarningAsError=true`（`lake env lean` 不加载 `leanOptions`）且依赖模块已构建。
- 完整 `lake build` 等待仓库级锁：等待至锁释放或用户取消，不启动第二个全量；无法加锁按停止条件报告。
- 失败归因不明时保留退出码与原生输出，不盲目重复运行全量或多种子/多参数重试；按 M19 分批配方排查 Rust 侧失败（`.agents/runbooks/m19-batched-full-regression.md`）。

## 回滚

不适用于产品状态（无已跟踪文件变更）。依赖源码与构建产物只写入被忽略的 `formal/.lake` 与用户缓存 `~/.cache/mathlib`；需要清理时在 `formal/` 内执行 `lake clean` 或删除 `formal/.lake`（可连同 `~/.cache/mathlib`）后按「操作步骤」重建。不删除或修改 `formal/lake-manifest.json`、`formal/lakefile.toml`、`formal/lean-toolchain` 及 Lean 源码。

## 证据

- change `2026-12-20-lean-formal-verification`（工作区 `/home/daivy/projects/RTsql-changes/2026-12-20-lean-formal-verification`，分支 `changes/2026-12-20-lean-formal-verification`）Iteration 001 / Cycle 000 Act Response「T2 工作区、依赖与质量门」「T3 定理先行 RED / 完成 GREEN」「公理审计、入口与结构检查」「并发机制查证」与 Plan Review（`accepted`，独立核对 `du -sh`、trace、setup JSON、84 导出定理审计）；实现提交 `5d42115`。
- 同 change Iteration 002 / Cycle 000 Act Response「Lean 定理先行 RED」「Lean 完成 GREEN」与 Plan Review（`accepted`，独立重跑四目标单目标 `lake build` 与 33 条 `#print axioms`）；实现提交 `f0bb985`。
- `formal/README.md`（工具链/Mathlib 锁定、预编译缓存与离线复用、质量门与失败条件、检查命令汇总、模块映射与假设清单；位于 change 分支，合并后进入 master）。
- `.agents/runbooks/m19-batched-full-regression.md`（Rust 侧全量回归分批配方，本 Runbook 只引用）。
- 适用限制：实测环境为 2026-12-20 本机（Linux x86_64 WSL2 6.18.40.1、32 逻辑处理器、7GB 内存），耗时/内存/磁盘数字为该现场实测值，换机须重测并刷新本条目；完整 `lake build` 尚未执行，须待 MS97 在 `<git-common-dir>/full-test.lock` 下首次验证；`formal/` 尚未合并进 master。
