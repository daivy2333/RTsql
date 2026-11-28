# M03 固定 32 字节 Key

- **分类**：architecture
- **范围**：B-Tree Key 编码
- **不变量**：B-Tree Key 固定 32 字节存储；放不下的完整值 SHALL NOT 截断、SHALL NOT 给列加长度上限
- **证据**：`src/storage/btree/`
- **状态**：active
