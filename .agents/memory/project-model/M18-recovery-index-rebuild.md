# M18 恢复路径索引去信任与重建不变量

- **分类**：domain
- **范围**：WAL 恢复 × B-Tree 索引一致性
- **不变量**：
  - BufferPool 页驱逐按 LRU 而非树拓扑刷盘——checkpoint 后的运行期修改使磁盘 B-Tree 同时含洞（已刷盘父页指向未刷盘子页）与孤儿页（已刷盘但不可达），任何 catalog root 同步策略都无法修复
  - `redo_count > 0`（不洁关闭）时恢复路径 SHALL 零消费磁盘索引树：`old_row_id` 由数据页自建的磁盘版本多映射按 `max{rid < record.row_id}` 派生，重放后从最终数据页重建各表 PK 索引（链尾回溯 + 重复 PK 显式报错）并换入
  - `redo_count == 0`（checkpoint-clean 关闭）时磁盘树可信
  - 数据页不受此影响——WAL 位置寻址重放以数据页为权威
  - 触碰驱逐/刷盘路径的性能改动实施前 SHALL 对照本条
- **证据**：`src/wal/recovery.rs::rebuild_pk_indexes`；重开与崩溃复现见 `.agents/runbooks/`（`in-process-reopen-testing.md`、`index-page-corruption-injection.md`）
- **状态**：active
