# MS74 导出、备份与格式代际兼容合同

- Status: ready
- Outcome: dump/restore 保留包括 NaN/±Inf 在内的值并具备明确定义的一致快照与失败语义；备份行数验证对任意合法表名正确；文件格式与目录代际兼容、升级策略成为可回归合同。
- Rationale: 审计发现 dump 通过 value_to_json 把 NaN/Inf 变 NULL、dump 无一致快照、restore 逐条提交失败留前缀、备份行数取样未转义表名；后续功能持续改目录与页格式，需要显式代际合同。
- Dependencies: None
- Scope: ISS96（dump/restore 的 NaN/±Inf 保真）；ISS97（dump 一致快照或明确并发限制、restore 失败与部分提交语义定义并文档化）；ISS98（备份与 CLI 行数取样复用 quote_ident）；I118（新二进制读声明支持的旧代际、写当前代际、旧二进制拒绝新格式、升级前备份且只向前、降级走 dump/restore、逐代格式回归矩阵）；协议版本、文件格式版本与目录代际分别管理。
- Non-goals: server 运行中管理面备份入口（MS77）；WAL 分段（I102，D-candidate）；跨进程多写者；新增格式代际本身。
- Stable result: 备份、导出、恢复与格式升级可安全迁移数据，后续持久化演进有兼容测试基线。
- Exit criteria: NaN/±Inf 经 dump→restore 往返保真；dump 并发一致性语义与 restore 失败后状态有测试和文档；含双引号表名的备份行数验证通过；声明支持的每个旧代际完成打开、查询、写入、恢复、完整性与 dump-restore 回归；ISS96、ISS97、ISS98 与 I118 处置关闭。
- Related changes: None
- Consumes: ISS96、ISS97、ISS98、I118
- Split signals: 若为 dump 一致快照需要改动执行器读面或事务快照，可拆出快照能力；若格式代际升级需要新文件头或迁移工具超过单阶段容量，按格式代际与升级入口拆分。
