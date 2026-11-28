# M15 命名规范

- **分类**：domain
- **范围**：代码风格
- **不变量**：
  - 模块名：snake_case（buffer_pool、slotted_page）
  - 类型名：PascalCase（PageGuard、WalRecord）
  - 常量：SCREAMING_SNAKE_CASE（MAX_RETRY_COUNT）
  - 布尔值：is_/has_/can_/should_ 前缀
  - 集合：复数形式（pages、slots）
- **证据**：`src/` 现网代码一致性（抽样）
- **状态**：active
