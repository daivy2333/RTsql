# M04 SlottedPage 页格式 + Logical Row ID

- **分类**：architecture
- **范围**：数据页存储格式
- **不变量**：
  - Slot 6B = `{ logical_id: u16, offset: u16, length: u16 }`
  - Header `next_logical_id: u16`（递增分配，永不回收）
  - RowId.slot_id = logical_id（稳定跨 compact）
- **证据**：`src/storage/page_format/slotted_page.rs`（SlottedPageHeader）
- **状态**：active
