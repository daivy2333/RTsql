# M05 自定义二进制序列化（Tag + Value）

- **分类**：architecture
- **范围**：tuple 字节布局
- **不变量**：
  - Int = [Tag 0x01][8 bytes i64 LE]
  - String = [Tag 0x02][2 bytes len][N bytes UTF-8]
  - Null = [Tag 0x03]
  - Float = [Tag 0x04][8 bytes f64]
  - Bool = [Tag 0x05][1 byte]
  - Date = [Tag 0x06][4 bytes LE]
  - Timestamp = [Tag 0x07][8 bytes LE]
  - 长字符串 = [Tag 0x08][u32 len]；DECIMAL = [Tag 0x09][scale][i128 LE]；BLOB = [Tag 0x0A/0x0B]
  - 格式版本保持 1；`__tables` 与 `__columns` 不因新类型增加字段
- **证据**：`src/executor/value.rs`, `src/storage/page_format/tuple.rs`
- **状态**：active
