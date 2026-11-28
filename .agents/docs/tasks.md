# tasks — 任务与里程碑路线

路线叙述、依赖关系图、平衡与拆分审计，以及与 change 的同步规则。Milestone 条目各自成文于 `.agents/docs/milestones/`，运行状态由 `docs-maintainer` 按用户指令同步；路线结构由 `milestone-planner` 规划与调整。进行中、待办与阻塞由各 `MSxx` 的 Status 与活跃 change 表达，完成叙事只写在对应 `MSxx` 的 Status 一处。

## 命名与编号规范

- **MSxx**：Milestone 编号（2 位零填充，递增不重用）。
- **状态**：`planned` / `ready` / `active` / `completed` / `superseded`；阻塞由所属 change 的 Cycle 状态承载，MS 层不设 `blocked`。
- 实施单位是 change：每个 change 内按 Iteration 与 Cycle 组织任务，任务编号在 change 的 `tasks.md` 与 Cycle 文件中分配，不在本文件登记。

## 路线叙述

初版后统一路线（2026-09-24 规划、2026-10-01 用户批准重排：功能补齐前置、性能优化殿后独立，均无硬前置，编号与执行序无关；2026-10-19 用户批准底层设计批 MS30–MS32 前置）。2026-10-23 性能批 MS22 退出本图，退回 improvements，候选见 `.agents/memory/improvements/`。MS45–MS58 已完成，MS59–MS60 已登记为待执行。

## 依赖关系图

```
MS23 约束面 ──(唯一索引/约束语义)──→ MS24 写面
MS23 ──(索引基建)──→ MS21 DDL/二级索引
MS18 one-shot 性能 ──(checkpoint 策略面)──→ MS26 运行形态 ──(存储后端)──→ MS27 存储演进
MS25 SQL 读面 · MS20 ATTACH 跨库（独立，序自由）
MS30 语义绑定层 ──(绑定结果/参数定型输入)──→ MS31 类型化 API
MS32 执行资源契约（无硬前置，建议序 MS30 后避开 JOIN 同面并发改动）
全部功能带（MS28/MS29/MS20-T02/MS27）──→ 底层设计批（MS30–MS32，2026-10-19 批准）
MS33 持久化失败与 DROP 边界（无硬前置）──→ MS34 取消与事务收尾 ✓
MS33 ──→ MS35 空闲页跨重启复用
MS33 ──→ MS36 历史库与 dump 兼容
MS37 缺陷台账收口（无前置）──→ MS38 索引键编码与字符串索引 ──→ MS39 组合索引与范围访问
MS40 Join 算法补全与 ADD COLUMN 目录面两条缺陷（无硬前置；Join 与 ISS39、ISS40 分 change；建议序 MS37 后）
MS41 构建与兼容验证基线 ✓（macOS 未运行，用户决定不再等待）
MS42 可组合模块边界 ✓ ──→ MS43 异步服务状态协作 ✓ ──→ MS44 统一分级诊断 ✓
MS45 主命令 profiling 不再因索引扫描中止 ✓（无前置）
MS46 无键行版本链进入 GC ✓（无前置）
MS47 类型化批量写入入口的去留 ✓（无前置；建议序 MS45、MS46 之后）
MS48 模块边界与会话通道收口 ✓（无前置）
MS49 诊断上报与比较指标 ✓（无前置；建议序 MS48 后）
MS50 结果消费与值类型 ✓（无前置）
MS51 查询代价与 JOIN 重排 ✓（无前置）
MS52 撕裂树与跨进程访问的去留 ✓（无前置）
MS53 复制、分配与行锁 ✓（无前置；建议序 MS49 后）
MS52 ──→ MS54 脏页批量写与 I/O 后端 ✓
MS55 索引页空间与锁 ✓（无前置；建议序 MS52 后）
MS56 加密库伴生文件的机密性 ✓（无前置）
MS57 加密库的密钥缓存与输入通道 ✓（无前置；建议序 MS56 后）
MS58 命令行长会话 ✓（无前置）
MS59 网络服务会话（无前置；建议序 MS58 后）
MS60 跨文件一次提交与调用方操作（无前置；建议序 MS58、MS59 后）
```

## 平衡与拆分审计

- 每阶段保持一个可独立验收的稳定结果：功能批（MS18–MS29）、底层设计批（MS30–MS32）、持久化与写面（MS33–MS36）、查询与索引（MS37–MS40）、构建与模块边界（MS41–MS48）、诊断与性能定向优化（MS49–MS55）、加密（MS56–MS57）、长会话与服务入口（MS58–MS59）、跨文件提交（MS60）。
- 已完成的性能阶段均为「先测量再决定」：MS52–MS55 的结论包含「保留原实现」这一合法结局，后续阶段不得把未证实的收益算进自己的范围。
- MS58–MS60 按入口与故障域拆分：命令行长会话（CLI 层）、网络服务会话（协议与连接生命周期）、跨文件提交（持久化协议）。三者可用同一组附加库回归面相互验证，但不合并为一个里程碑。
- I097（io_uring 建环复用）不重开 MS54 的比较；I098/I099 同属 MS60，因为调用方操作要加入同一次提交。

<!-- arc: a61891f --> 11 段已归档 (2026-10-20)：MS18-MS21、MS23-MS29 已完成里程碑段（用户指令「做完了的不管时间长短也都进行归档」；MS22/MS30-MS32 planned 保留；各段 Status/Outcome/Scope 原文经 git show a61891f:.agents/docs/tasks.md 取回）

<!-- arc: 4190580 --> 「最近完成」段已归档 (2026-10-20)：2026-09-25～2026-10-15 十九批完成记录（用户指令「最近完成也可以清理，没必要保留」；各批原文经 git show 4190580:.agents/docs/tasks.md 取回，权威记录在各归档 change carrier；完成状态摘要见各 `MSxx` 的 Status 与「依赖关系图」的 ✓ 标记）
<!-- arc: 0a08b14 --> 7 段已归档 (2026-10-25)：MS30 / MS31 / MS32 / MS33 / MS34 / MS35 / MS36 已完成里程碑段（用户指令「把已经做完的ms和issue，I条目等等都归档了吧，直接做就行」；MS22 superseded 保留；MS30–MS33 的完成态原文经 git show 0a08b14:.agents/docs/tasks.md 取回；MS34–MS36 的完成态原文自 0a08b14 之后进入工作区，随本次归档所在提交以 diff 形式可取回——git show <该提交> -- .agents/docs/tasks.md；完成摘要仍见各 `MSxx` 的 Status 与「依赖关系图」的 ✓ 标记）

<!-- arc: 08e474c --> 9 段已归档 (2026-10-30)：MS22（superseded，退回 improvements）/ MS37 / MS38 / MS39 / MS40 / MS41 / MS42 / MS43 / MS44（MS37–MS44 于 2026-10-26～2026-10-30 全部 completed，对应 change 已归档；用户指令「把已经做完的、排期的、关闭的都清理归档一下」；段原文经 git show 08e474c:.agents/docs/tasks.md 取回；完成摘要仍见各 `MSxx` 的 Status 与「依赖关系图」的 ✓ 标记）

<!-- arc: 6ad789a --> 5 段已归档（2026-11-18，按新规范移除文件级状态段与路线叙述）：顶部「最后更新」摘要、「路线图结构」段、「D-candidates」段、「长期方向」段、依赖关系图后的执行序叙述段，以及「进行中」「已承诺待办」「阻塞」三段，全文见 `git show 6ad789a:.agents/docs/tasks.md`。

<!-- arc: 2026-11-28-init-upgrade --> MS45–MS60 条目已拆为 `.agents/docs/milestones/MS45-*.md` 至 `MS60-*.md`（2026-11-28 按新规范迁移，正文迁入条目文件，本文件只留路线叙述、依赖图、审计与同步规则）。

## 与 change 的同步规则

- 已批准的 change 在 `.agents/changes/` 中管理；change 收尾（Review Result 为 `accepted`）后，`docs-maintainer` 将结果同步到对应 milestone 的 Status 与 Related changes。
- milestone 的成果、稳定基线、依赖调整由 `milestone-planner` 执行；本文件不保存未批准想法。
- 已完成 change 的全文保留在 git 历史中（收尾合并提交的第二父），不在工作区重复保留。
