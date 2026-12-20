# MOD13 公共结果与类型

- **状态**：active
- **路径**：`src/result.rs`
- **职责**：定义库执行结果的公共类型与行游标消费接口。
- **行为**：`SqlOutcome` 区分查询结果（列元数据与原生 `Value` 行）和写影响行数；`SqlError` 携带消息与可选 SQLSTATE，`ColumnMeta` 携带列名与声明类型（不可得为 `None`）。`RowCursor` 支持读取列元数据与按批拉取，丢弃游标不提交也不回滚调用方事务；`value_to_json` 是 CLI 与协议边界的共用值转换。
- **边界**：不解析或执行 SQL、不持有事务；执行与事务由 MOD04、MOD06 负责，呈现由 MOD10 与 MOD11 负责。
- **关联**：MOD01、MOD04、MOD10、MOD11
