# MS71 显式事务 DDL 与错误合同

- Status: planned
- Outcome: 显式事务内可执行 DDL 具有单一可回滚合同：支持的 DDL 在事务提交前不发布、回滚完整撤销，失败不遗留活跃事务；主要错误类别有稳定 SQLSTATE，面向客户端/协议的错误消息不泄露本地路径或页号。
- Rationale: 当前 CREATE/DROP TABLE/VIEW 在显式事务内立即生效且不可回滚，其他 DDL 被点名拒绝，写后 DROP TABLE 再 ROLLBACK 可使回滚失败并留下活跃事务；同时 SQLSTATE 覆盖不足以支撑 server 错误合同。用户 2026-12-18 选定实现完整可回滚 DDL。
- Dependencies: MS70
- Scope: 按用户裁定实现完整可回滚 DDL：需求阶段盘点既有 DDL 范围（CREATE/DROP TABLE、CREATE/DROP VIEW、CREATE/DROP INDEX、ALTER TABLE、TRUNCATE 等），确定目录、数据页、索引与 WAL/恢复在提交前不发布、回滚撤销、提交点发布的语义；修正 DROP TABLE 后回滚失败与活跃事务残留；定义并实现主要错误类别 SQLSTATE（唯一键、键缺失、非空、类型门、锁等待、事务、组提交、备份、导出等）与面向客户端错误消息脱敏；更新 README 与错误文档。
- Non-goals: 新 server 协议错误 JSON schema（MS75）；与事务无关的 DDL 新功能；行级安全与权限；分布式事务。
- Stable result: 显式事务内 DDL 可随事务提交或回滚，失败与回滚不残留事务资源；错误可按 SQLSTATE 分类且不泄露服务器路径。
- Exit criteria: 显式事务内各类 DDL 的成功提交与回滚结果有真实入口测试（含写后 DROP TABLE 再 ROLLBACK）；崩溃与恢复后目录、数据页和索引状态收敛；主要错误类别返回约定 SQLSTATE，客户端错误消息不含本地路径或页号；ISS91、ISS95 处置关闭；受影响回归集按 M19 通过。
- Related changes: None
- Consumes: ISS91、ISS95
- Split signals: 完整可回滚 DDL 若跨越目录事务化、索引/数据页回滚、崩溃恢复多个故障域或超出单阶段容量，按目录发布回滚与索引/数据页回滚拆分，或把错误/SQLSTATE 拆出；若需改变磁盘格式，先与 MS74 格式代际合同协调。
