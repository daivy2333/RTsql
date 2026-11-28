# M02 两层分离索引结构

- **分类**：architecture
- **范围**：B-Tree 索引层 + 数据页层
- **不变量**：
  - 索引页存 (key → row_id_pointer)，数据页存实际 row（独立管理）
  - SHALL NOT 采用 SQLite 聚簇索引模式
- **证据**：`src/storage/btree/`, `src/storage/data/table_manager.rs`（data_page_head）
- **状态**：active
