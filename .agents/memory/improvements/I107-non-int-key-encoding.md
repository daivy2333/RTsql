# I107 非 INT 类型的键编码

- **方向**：让字符串等非 INT 类型可以作主键与唯一键。顺序是：定键编码方案（变长键 B-Tree，或定长哈希键加碰撞检测）→ 改节点布局与磁盘格式 → 改唯一性判定 → 最后去掉计划期的拒绝。
- **依据**：B-Tree 键定长 32 字节（`src/storage/page_format/key.rs:4`），叶槽条目 38 字节（`src/storage/btree/node.rs:211`）；`to_key()` 只对 Int 返回键（`src/executor/value.rs:395-405`）；字符串二级索引键在转义后不超过 32 字节时才入树（`src/executor/value.rs:407-422`）。因此三条声明被点名拒绝（2026-11-29 实测，SQLSTATE 0A000）：非 INTEGER 主键（`src/parser/planner/ddl_dml.rs:1396`）、非 INT 列 UNIQUE（`:1437`）、组合 UNIQUE（`:1450`）。只删掉计划期的拒绝行不等于放开：行会照存，但不进索引，也没有唯一性检查。
- **影响**：磁盘格式与旧库兼容（目录行布局代际之外的又一处布局变化）、恢复时的索引重建、完整性校验、与 sqlite 的差分测试白名单。两条路线的工作量都没有估算。
- **状态**：promoted（2026-12-04 经 MS66 非 INT 键编码批准纳入；键编码路线、类型清单与旧库兼容在需求阶段裁定；原登记 2026-11-29 用户确认，来源分析 `.agents/analysis/2026-11-29-engineering-directions-and-user-defined-semantics.md`「点名拒绝的放开评估」节；未参与 2026-10-19 逐项排序）
