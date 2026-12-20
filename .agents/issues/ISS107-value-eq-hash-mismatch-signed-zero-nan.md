# Value 的 Eq/Hash 不一致：0.0 与 -0.0 进入不同哈希桶使 DISTINCT/集合/分组保留重复结果，NaN 违反 Eq 自反性

- Status: open
- Filed: 2026-12-20
- Source: goal 驱动的 Lean 形式化验证任务发现（调度方已核实代码位置；相关分析见 `.agents/analysis/2026-12-20-lean-formal-verification-applicability.md` Q2／未确认项 8 与风险项 3）
- Environment: Linux x86_64（WSL2），Rust 2021 edition / Cargo，master revision `2e5b76f`。源码与既有测试静态核对；未运行动态复现。

## 缺陷描述

预期：`Value` 同时实现 `PartialEq`、`Eq` 与 `Hash`，必须满足 Rust 容器合同——`a == b` 时 `hash(a) == hash(b)`，且 `Eq` 自反（`a == a`）；集合、去重、分组与 `Value::equals` 的相等语义一致。项目既有契约（MS66 D3，`src/executor/value.rs:979-995` 的 `canonical_key_bytes` 文档）也写明规范字节是 `Value::equals` 的哈希输入映像，其中 Float 将 `-0.0` 归一为 `+0.0`、NaN 返回 `None`（不能作为键值）。

实际：
- `impl PartialEq for Value`（`src/executor/value.rs:329-348`）Float 分支使用 IEEE `a == b`：`Value::Float(-0.0) == Value::Float(0.0)` 为 true；NaN 不等于自身。第 352 行 `impl Eq for Value {}` 使 `Eq` 自反假设与 NaN 行为冲突。
- `impl Hash for Value`（`src/executor/value.rs:356-377`）Float 分支 `f.to_bits().hash(state)`（第 364 行）直接按位模式哈希；`-0.0`（符号位为 1）与 `0.0` 哈希不同，NaN 也未归一。相等值进入不同桶，`HashSet`/`HashMap<Vec<Value>>` 因而把它们当作不同键；NaN 因 `!=` 自身可在集合中重复存在。
- `Value::equals`（`src/executor/value.rs:458-487`）同型 Float 同样使用 `a == b`，跨类型 Int/Float 隐式转换比较；与 `Value` 的 `Eq`/`Hash` 合同以及 `canonical_key_bytes` 的「哈希输入映像」文档整体不一致。
- 受影响消费点（直接用 `Value` 的 `Eq`/`Hash` 作键，未走 `canonical_key_bytes`）：
  - 行级 DISTINCT：`src/executor/distinct.rs:50`（`HashSet<Vec<Value>>`）
  - UNION/INTERSECT/EXCEPT 去重：`src/executor/set_operation.rs:94,117`
  - 窗口 PARTITION BY 分组：`src/executor/window.rs:106`（`HashMap<Vec<Value>, Vec<usize>>`）
  - DISTINCT 聚合：`src/executor/aggregate.rs:63,66,71`（`HashSet<Value>`，COUNT/SUM/AVG DISTINCT）
  - GROUP BY 分组：`src/executor/aggregate.rs:354`（`HashMap<Vec<Value>, Vec<AggregateState>>`）
  - 递归 CTE 的 UNION 去重：`src/executor/recursive_cte.rs:130`
  - 半连接/反连接（IN/EXISTS/NOT IN/NOT EXISTS）：`src/executor/semi_join.rs:52,215,261,300,349` 与 `src/executor/anti_join.rs:64,218,275,318,391`（键构造 `build_left_key`/`build_right_key` 未做 signed-zero 归一，见 `semi_join.rs:120-170`、`anti_join.rs:126-170`）
  - 正常 hash join 不在此列：`src/executor/join.rs:139-146` 的 `normalize_signed_zero_key` 显式把等于零的 Float 收成正零；sort-merge join 使用自有比较器（`src/executor/sort_merge_join.rs:179` 显式处理 NaN）。
- 可达性：
  - `-0.0` 可由 SQL 字面量与算术产生并写入 FLOAT 列；既有测试 `tests/non_int_primary_key_test.rs:308-310` 的 `INSERT ... VALUES (-0.0, ...)` 已走 SQL 字面量通道；一元负号常量折叠见 `src/parser/planner/aggregate.rs:320-321`、`src/parser/planner/ddl_dml.rs:1087-1088`。
  - NaN 不能作为键值：键位门在 `src/executor/insert.rs:171-175`、`src/executor/update.rs:636`、`src/executor/upsert.rs:226`、`src/executor/alter_table.rs:224` 以 `InvalidKeyValue` 点名拒绝。SQL 无 NaN 字面量通道，CLI 无法构造 NaN（`README.md:338`；`tests/non_int_primary_key_test.rs:315` 注释）；库 API 可直接传入 `Value::Float(f64::NAN)` 写入非键 FLOAT 列，写路径未对非键 FLOAT 拒绝 NaN。

根因：Confirmed（源码/文档）。Rust `Hash` 与 `PartialEq` 合同被破坏；不是单一消费点问题。

最短复现路径（未运行动态复现；源码推导的预期观察点）：
- SQL 形态：
  ```sql
  CREATE TABLE t (x FLOAT);
  INSERT INTO t VALUES (0.0);
  INSERT INTO t VALUES (-0.0);
  SELECT DISTINCT x FROM t;              -- 预期 1 行；实际 2 行（0.0 与 -0.0 各保留一行）
  SELECT COUNT(DISTINCT x) FROM t;       -- 预期 1；实际 2
  SELECT x FROM t UNION SELECT x FROM t; -- 预期 1 行；实际 2 行
  SELECT x, COUNT(*) FROM t GROUP BY x;  -- 预期 1 组；实际 2 组
  ```
- 库 API 形态（NaN）：通过库 API 向非键 FLOAT 列写入两行 `Value::Float(f64::NAN)`，再执行 `SELECT DISTINCT x FROM t`／`SELECT COUNT(DISTINCT x) FROM t`；预期按已裁定 NaN 语义一致处理，实际因 `NaN != NaN`，`HashSet<Value>` 可同时保留两行，DISTINCT 去不掉、COUNT(DISTINCT) 多计。

## 影响

- 用户可见错误结果：FLOAT 列同时含 `0.0` 与 `-0.0` 时，`SELECT DISTINCT`、`UNION`/`INTERSECT`/`EXCEPT` 保留重复行，`COUNT(DISTINCT)`/`SUM(DISTINCT)`/`AVG(DISTINCT)` 多计；`GROUP BY`、窗口 `PARTITION BY` 把本应同组的行拆成两组；`IN`/`EXISTS` 半连接漏匹配、`NOT IN`/`NOT EXISTS` 反连接误输出（因 `0.0 == -0.0` 在比较路径为真，但哈希查找未命中）。
- NaN 导致 `Eq` 自反性失效，所有基于 `Value` 的哈希容器行为未定义于 Rust 合同；`canonical_key_bytes` 的键语义（归一 `-0.0`、拒绝 NaN）与执行器集合路径分叉，后续 Lean 形式化验证的 `Value` 共享契约无法建立一致等式模型。
- 关联面：索引键/唯一约束使用 `canonical_key_bytes`（`-0.0`/`0.0` 归一为同键、NaN 拒绝），与上述集合路径结果不一致，可能产生「唯一索引判重但 DISTINCT 不折叠」的内部不一致。

## 事件记录

None。静态核查发现，未引发已记录的用户故障。

## 处置

同类排查（根因模式：手写 `PartialEq`/`Eq`/`Hash` 的浮点分支以 IEEE `==` 作相等、以 `to_bits()` 作哈希，未归一 `-0.0`、未处理 NaN；以及以 `Value` 为键的哈希容器消费点）：

- `Value`（`src/executor/value.rs:329-377`）：已复现。本 Issue 主体，`-0.0`/NaN 合同破坏。
- `ValueRef`（`src/executor/value_ref.rs:31-75`）：已复现（同型实现：Float `PartialEq` 用 `a == b`、`Eq` 空实现、`Hash` 用 `f.to_bits()`）。当前生产代码未发现以 `ValueRef` 为 `HashSet`/`HashMap` 键的消费点（仅 `value_ref.rs:272-273` 哈希一致性单测），影响列为待确认；修复时须与 `Value` 同步。
- `RowId`（`src/storage/page_format/row_id.rs:4`）与 `PageId`（`src/storage/page_id.rs:4`）：不适用。字段为整数，derive 的 `PartialEq`/`Eq`/`Hash` 一致。
- `Value` 哈希键消费点：`distinct.rs:50`、`set_operation.rs:94,117`、`window.rs:106`、`aggregate.rs:63,66,71,354`、`recursive_cte.rs:130`、`semi_join.rs:52,215,261,300,349`、`anti_join.rs:64,218,275,318,391` 已复现（源码确认，未跑定向动态用例）；`join.rs` 的 signed-zero 归一使 `-0.0` 不适用；NaN 语义按下方用户 2026-12-20 裁定保持 IEEE，不在本次修复范围；`semi_join.rs:70`、`anti_join.rs:75`、`scalar_subquery_filter.rs:31`、`subquery_eval.rs:44` 的 `HashMap<Vec<(String, Value)>, ...>` 缓存键待确认（键碰撞/缺失可能表现为重复计算而非错误结果）。
- 非 `Value` 键容器：`foreign_key.rs:242`、`wal/recovery.rs:114` 等以 `Vec<u8>`/派生键字节为键，不适用。
- `node.rs::min_keys` 返回 48 与 `btree.rs::MIN_KEYS = 46` 不一致：见本次任务发现 B 的判定，属 Minor 不登记 Issue，不在本 Issue 范围。

用户裁定（2026-12-20）：保持 IEEE 语义——NaN ≠ NaN，`Value::equals` 不变；不引入 PostgreSQL 式 NaN 相等，也不移除 `impl Eq`。

修复范围与替代方案：本次修复只做 `-0.0` 哈希归一——`Value::hash` 的 Float 分支按 `canonical_key_bytes` 已确立的契约把 `-0.0` 归一为 `+0.0` 后再哈希，使相等值哈希一致；`ValueRef`（`src/executor/value_ref.rs:31-75` 同型实现）同步处理。`Value::equals`/`PartialEq` 与 NaN 比较语义不变；`impl Eq for Value` 的 NaN 自反性例外在代码注释与 `formal/README.md` 的假设清单中显式记录，不隐藏。未选方案一「PostgreSQL 式 NaN 相等」：会把 `NaN = NaN` 改为真，改变 `Value::equals` 与 SQL 比较语义并需同步排序及 `canonical_key_bytes` 的 NaN 键位策略，与用户裁定的 IEEE 语义冲突。未选方案二「移除 `impl Eq` 改用规范字节键」：`Value`/`ValueRef` 被大量 `HashSet`/`HashMap` 直接用作键，移除 `Eq` 或改造容器键形态涉及广泛接口与调用面，超出本次缺陷的最小修复范围。

承载位置与关闭：修复由 change `2026-12-20-lean-formal-verification` 的专门 Iteration 承载（M23：由 `plan` 在该 change 的 Iteration Map 追加一轮专门 Iteration）；修复完成后由 Recorder 关闭本 Issue。处置指针：`fixed → change 2026-12-20-lean-formal-verification`。

回归用例面：修复必须覆盖同一列并存 `0.0` 与 `-0.0` 时的 DISTINCT、UNION/INTERSECT/EXCEPT、COUNT/SUM/AVG(DISTINCT)、GROUP BY、窗口 PARTITION BY、半连接/反连接结果；修复前观察 RED（0.0 与 -0.0 被判为不同项/不同分组或 join 未匹配），修复后观察 GREEN（二者按相等值归一处理）。

残留边界：NaN 路径不受本次修复影响——NaN ≠ NaN 保持，集合/去重/分组路径按 IEEE 语义处理（哈希容器中 NaN 不因相等而合并）；`canonical_key_bytes` 对 NaN 仍返回 `None`，键位路径仍拒绝 NaN 键值。后续不得把 NaN 在 DISTINCT/集合中的行为写成已修复。

进展（2026-12-20）：修复由 change `2026-12-20-lean-formal-verification` 的 Iteration 000 / Cycle 000 承载，并已被 Plan Review 判定 `accepted`；实现提交为该 change 分支 `changes/2026-12-20-lean-formal-verification` 上的提交 `abf46a1`（回归测试位置与同类排查结论见该 Cycle 的 Act Response「ISS107 关闭指针（供 Recorder 关闭时引用）」）。change 分支尚未合并进 master，主分支仍存在本缺陷，故本 Issue 保持 `open`，暂不关闭；关闭条件：change 合并进 master 后由 Recorder 执行关闭（状态迁移记录：无状态迁移，2026-12-20 保持 `open`，原因：修复仅在 change 分支、尚未合并；指针：change `2026-12-20-lean-formal-verification` 提交 `abf46a1`）。

## 证据

- 源码：`src/executor/value.rs:329-348`（`PartialEq`）、`:352`（`impl Eq`）、`:356-377`（`Hash`）、`:458-487`（`Value::equals`）、`:979-995`（`canonical_key_bytes` 文档与 `-0.0` 归一/NaN `None`）；`src/executor/value_ref.rs:31-75`（同型实现）。
- 消费点：`src/executor/distinct.rs:50`；`src/executor/set_operation.rs:94,117`；`src/executor/window.rs:106`；`src/executor/aggregate.rs:63,66,71,354`；`src/executor/recursive_cte.rs:130`；`src/executor/semi_join.rs:52,120-170,215,261,300,349`；`src/executor/anti_join.rs:64,126-170,218,275,318,391`；`src/executor/join.rs:139-146`（signed-zero 归一对照）。
- 键位门与可达性：`src/executor/insert.rs:171-175`、`src/executor/update.rs:636`、`src/executor/upsert.rs:226`、`src/executor/alter_table.rs:224`；`src/parser/planner/aggregate.rs:320-321`、`src/parser/planner/ddl_dml.rs:1087-1088`；`tests/non_int_primary_key_test.rs:308-310,315`；`README.md:338`。
- 既有测试现状：`tests/sort_merge_join_test.rs:248-271`（signed-zero 仅覆盖 hash/sort-merge join，且 hash join 经 `normalize_signed_zero_key`）；`distinct`/`set_operation`/`window`/`aggregate`/`semi_join`/`anti_join`/`recursive_cte` 路径无 signed-zero 或 NaN 去重用例。
- 分析文档：`.agents/analysis/2026-12-20-lean-formal-verification-applicability.md` 中 `value_eq_order_contract` 待裁定缺口、Q2、未确认项 8、风险项 3。
