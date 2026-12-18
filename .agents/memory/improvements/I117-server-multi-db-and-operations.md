# I117 服务端多库注册表与运行管理面

- **方向**：自研 server 支持一个进程管理多个数据库文件：协议 v1 携带数据库名，服务端维护“名称 → 库文件”注册表，第一版由服务配置提供数据库，`CREATE DATABASE`/`DROP DATABASE` 等库管理 DDL 后补；单库是注册表只有一个条目的特例。服务端配置与运行管理面覆盖监听、TLS、数据库注册、用户配置、日志与健康检查、连接/会话信息、慢查询/错误观测；运行中备份由管理接口触发进程内 `Database::backup_to` 停写备份（与 I101 对接），WAL 分段/I102 仅在增量备份、时间点恢复或连续归档需求成立时启动。服务端观测优先复用现有统一诊断门面，不另建监控系统。
- **依据**：2026-12-15 用户确认方向；分析 `.agents/analysis/2026-12-15-product-direction-and-server-protocol.md` 决策记录 7、10 与补充意见。当前 `rtsql serve <db>` 只打开一个数据库（`src/cli/serve.rs`），引擎已有 `ATTACH` 与跨文件事务基础；`Database::backup_to` 已实现停写备份与副本验证（`src/database.rs`），但 CLI 在 server 持锁时无法打开库；WAL 为单个截断文件（I102）；统一诊断门面已存在（项目模型 M22）。
- **影响**：服务器启动/配置、数据库路由与权限隔离、跨库事务/访问策略、管理 API、在线备份入口、日志/健康检查/会话观测、与 I101/I102/M22 的边界；库管理 DDL 和跨库权限细节尚未决定。
- **状态**：promoted（2026-12-15 用户确认方向，来源分析 `.agents/analysis/2026-12-15-product-direction-and-server-protocol.md`；2026-12-18 用户批准路线，纳入 MS77）
