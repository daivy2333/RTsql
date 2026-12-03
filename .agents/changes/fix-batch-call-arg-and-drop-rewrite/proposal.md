# proposal — fix-batch-call-arg-and-drop-rewrite

两项已确证实质缺陷（ISS60、ISS61）合入一个 fix-batch change 修复。

- 用户裁定（2026-12-03，原话）：「可以合做一个change然后规划解决掉吧」——两项缺陷并入一个 change 解决。
- 缺陷台账：主仓库 `.agents/issues/ISS60-call-negative-literal-argument.md`、`.agents/issues/ISS61-apply-column-drop-republish-non-idempotent-rewrite.md`（提交 e3180f7，不在本 change 分支基点内，不复制进分支）。
- 调查输入（只读，不随本分支提交）：`.agents/analysis/2026-12-03-call-negative-literal-argument.md`、`.agents/analysis/2026-12-03-apply-column-drop-rewrite-idempotency.md`。

## 需求

### R1 — CALL 实参接受负数字面量（ISS60）

`CALL name(-<数值字面量>, …)` 经计划期折叠为负 `Value` 直传 handler，接受集与 MS60 A9「字面量 | 占位符」承诺及项目既有四处 `UnaryOp{Minus, 数值 Value}` 折叠先例对齐。边界拒绝面收窄仅限这一种形态：

- 折叠：`Expr::UnaryOp{op: Minus, expr: Expr::Value(SqlValue::Number)}` → `Value::Int(-n)` / `Value::Float(-f)`。
- 维持拒绝（0A000，`CALL ARGUMENT` 能力名，消息文本不变）：列引用、聚合、子查询、命名参、wildcard、`UnaryOp{Minus, 非数值}`（如 `-'a'`）、`UnaryOp{Minus, 占位符}`（`-?`）、`UnaryOp::Plus`（`+1`，与四先例现状一致）。

### R2 — DROP COLUMN 目录发布重跑幂等收敛（ISS61）

`apply_column_drop` 安装块在任一目录步骤（改写/约束节更新/列数下调/刷盘）失败后，登记驱动的重跑（通道 A：checkpoint/backup 前置发布；通道 B：重开 WAL Step 1.5）从任意部分中间状态收敛到与一次性成功发布一致的目录终态：

- 列行内容与序号收敛（含跨页部分平移、页内双副本残留）。
- 列数下调只在列行已收敛到目标时执行，不发布目录列行不支持的列数。
- 不产生 42703、按位错读、静默写入错误逻辑列、INTEGER UNIQUE 形态整库拒开。
- 正常路径（干净状态单次发布）最终目录页内容与现行实现一致。

### R3 — 确定性复现注入点（R2 的必要测试基础设施）

「先落盘后失败」的安装块刷盘中途失败序可在测试中确定性构造（既有一次性 `IoFailPoint` 在第一次写前失败，恰好保护了 W3b 所需序，无法复现）。注入点遵循项目测试支撑先例纪律：路径限定、默认不生效、一次消费、不携带任何运行身份（无 hash/指纹/revision/run-id/时间戳）。

## 场景草图

### R1 场景

| # | 类型 | 前置状态 | 触发动作 | 可观察结果 | 失败边界 |
|---|---|---|---|---|---|
| S1.1 | Happy | lib 注册操作 `op`（arity 1），`:memory:` 库 | `CALL op(-1)` | handler 收到 `Value::Int(-1)`，语句成功 | 现状 RED：0A000 `CALL ARGUMENT` |
| S1.2 | Happy | 同上 | `CALL op(-1.5)` | handler 收到 `Value::Float(-1.5)` | 现状 RED：0A000 |
| S1.3 | Sad | 同上 | `CALL op(-'a')` | 0A000 `CALL ARGUMENT`，零副作用 | 维持拒绝 |
| S1.4 | Sad | 同上 | `CALL op(-?)` | 0A000 `CALL ARGUMENT`（占位符不可计划期折叠） | 维持拒绝；先于参数个数校验 |
| S1.5 | Sad | 同上 | `CALL op(+1)` | 0A000 `CALL ARGUMENT` | 维持拒绝（悬置项按现状边界，见「明确不做」） |
| S1.6 | 回归 | 同上 | `CALL op(id)` / `CALL op((SELECT 1))` | 0A000，消息含 argument，零副作用 | 既有见证不回归 |
| S1.7 | 组合 | 注册 arity 2 操作 | `execute_with_params("CALL op(-1, ?)", [Int(3)])` | 折叠与占位符槽位并存：handler 收到 `[Int(-1), Int(3)]` | 编号 walker 已遍历 UnaryOp 内层，计数不受折叠影响 |
| S1.8 | 兼容 | CLI/serve 注册表恒空 | `CALL op(-1)` | 42883 未注册拒绝不变 | 空注册表面零变化 |

### R2 场景

| # | 类型 | 前置状态 | 触发动作 | 可观察结果 | 失败边界 |
|---|---|---|---|---|---|
| S2.1 | Happy 回归 | 建表（含 CHECK/非 CHECK 两形态） | 正常 `ALTER TABLE … DROP COLUMN`，close→reopen | 目录列行、列数、约束节、数据面、存活清单一致；integrity 无 error | 正常路径字节行为不变 |
| S2.2 | RED→GREEN（核心） | 多列表 + 布防第 N 次数据写失败，N 使失败落在列行页落盘之后 | DROP COLUMN（语句成功返回）→ 进程崩溃（不 close）→ reopen（Step 1.5 重跑）→ 再 close/reopen | 目录收敛到目标终态：列名/序号/列数正确，查询正确，integrity 无 error | 现状 RED：目录损坏（删错行/二次平移）；GREEN 后收敛 |
| S2.3 | RED→GREEN | CHECK 表 + 约束节 append 分配页写零失败（既有一次性 `DataWrite` 可构造） | DROP COLUMN 成功返回 → checkpoint 通道重跑 | 收敛正确：约束节、列行、列数一致 | 现状 RED：checkpoint 重跑非幂等改写删错行 |
| S2.4 | 幂等 | 已成功发布的 DROP COLUMN | 再次发布（checkpoint/重开重放） | 列数相等门早退，不改任何页 | 既有幂等语义保持 |
| S2.5 | 单元见证 | 任意部分中间状态（改写完成列数未下调/页内双副本） | 重跑发布 | 收敛到同一终态 | 幂等性不再依赖「改写之前判定」 |
| S2.6 | 防线保持 | 安装块失败窗口 | 读该表 | `ensure_readable` 点名拒绝（fail-closed）不回归 | — |
| S2.7 | 防呆（调查新发现） | DROP COLUMN 发布成功 → 再 ADD（或再 DROP）另一列 → 崩溃（无 checkpoint）→ reopen | Step 1.5 重放陈旧意图 | 意图被后续合法 DDL 取代：不改写、不降列数，目录保持正确 | 现状（代码序推演）：列数门方向盲导致重跑损坏；本 change 以收敛门控顺带关闭，另报 Issue 候选 |
| S2.8 | 兼容 | 旧格式 `ColumnNarrowing`（0x0A，无列名载荷）意图记录的 WAL | reopen Step 1.5 重放 | 干净状态按 removed_index 定位被删列正常发布；行为不劣于现状 | v1 解码面零改动 |
| S2.9 | 错误路径 | 发布步骤失败 | — | 语句仍返回成功、`keep_narrowing` 登记保留（现行语义） | 不改为失败上抛 |

## 明确不做

- `CALL op(+1)`（UnaryOp::Plus）折叠——ISS60 登记的悬置裁定（U2），四先例现状一致，维持拒绝。
- CALL 实参白名单放宽到表达式/常量子集——改变 `CallNode.args` 字面量直传合同，无验收需求支撑。
- 窄化机制的重新设计（失败原子化/私有 undo log）——分析选项 3，明确不推荐。
- checkpoint 九步内部「刷脏页成功后 WAL 截断前再失败」窗口（ISS61 U2）——相邻失败面，边界外记录。
- ISS60、ISS61 之外任何条目（含 I099 调用方操作机制方向、`write_row` 写路径）。
- 修复前已损坏库文件的修复/检测机制（本 change 防新增损坏，不做存量损坏恢复）。

## 与 Issue 的映射

| Issue | Requirement | 处置后 |
|---|---|---|
| ISS60 | R1 | open → fixed → 本 change（交付后由登记更新） |
| ISS61 | R2、R3 | open → fixed → 本 change（交付后由登记更新） |

## Gate 1 记录

- BDD 缺口扫描：完成（happy/sad/edge/组合/兼容/错误路径见上表；组合路径覆盖 CALL 实参与占位符编号 walker 交互 S1.7、窄化与 CHECK 存活清单交互 S2.1/S2.3、窄化与 checkpoint/WAL 重放两通道 S2.2–S2.4）。
- 用户批准：goal 授权（autopilot 注入，2026-12-03）——用户原话「可以合做一个change然后规划解决掉吧」批准两项缺陷合入一个 fix-batch change 解决；本 goal 指令构成 Gate 1「需求、BDD、场景、范围和 change 获批」检查点的批准，区别于跳过，检查标准不降低。
- 场景缺口处理：goal 派发语境按公共规则 › 行为约束 goal 条款取全局最优；S1.5（`+1`）与 ISS61 U2（checkpoint 九步窗）为条目内悬置项，按现状边界写入「明确不做」，不自行裁定展开。
- change 目录：`.agents/changes/fix-batch-call-arg-and-drop-rewrite/` 已创建，分支 `changes/fix-batch-call-arg-and-drop-rewrite` 已存在（调度器基于 master b51d6b9 预建）。
