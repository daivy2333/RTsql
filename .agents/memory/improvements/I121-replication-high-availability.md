# I121 复制与高可用

- **方向**：在自研 server 单进程多用户稳定、备份/恢复/升级合同成立，以及跨进程多写者（I114）完成设计验证之后，再确定并实现复制与高可用。先定目标、RPO/RTO、主备/多副本拓扑与恢复前提，再决定实现范围。
- **依据**：2026-12-15 用户接受方向（开源通用数据库、三入口共享引擎、功能最终全量，分发后置），分析 `.agents/analysis/2026-12-15-product-direction-and-server-protocol.md` 决策记录 11 将复制/HA 排在 server 单进程多用户稳定之后；2026-12-17 审计 `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md` 将复制/HA 列为需先做设计验证、暂不承诺实现的高成本事项。
- **影响**：WAL/恢复、checkpoint/备份、文件格式与升级、服务端运行管理面与跨进程协调；不阻塞自研 server 基础与单机多用户合同。
- **状态**：proposed（2026-12-18 按两份分析文档登记；未承诺实施、未排期；列入 tasks D-candidates）
