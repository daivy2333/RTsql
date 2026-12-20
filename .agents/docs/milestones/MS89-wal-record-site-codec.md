# MS89 WAL 记录与位点编解码

- Status: planned
- Outcome: MOD07 wal 的记录与帧编解码、校验错误分类、检查点位点长度分派与解码具有 Lean 模型与定理：全 0x01–0x0F 类型映射与往返、LSN 携带往返、截断/非法类型/校验失败分类、位点前缀长度分派与解封；以 MS73 的 WAL 畸形输入边界为基线。
- Rationale: WAL 模块的编解码/位点分类与 checkpoint/恢复状态机是两个独立验收结果；先固定记录格式与错误分类，供事务组提交与 WAL 协议模型导入。依赖 MS73 冻结帧长度与错误边界。
- Dependencies: MS82, MS73
- Scope: `Formal.Wal` 编解码部分：`wal_record_codec_roundtrip_and_errors`、`checkpoint_site_classification`；覆盖记录类型/字段布局/长度前缀/小端字段、完整与不完整帧、未知类型与校验错误、位点 v1/v2 与明文分派、长度不足与字段水位缺省。对齐 `tests/wal_record_test.rs`、`tests/wal_pair_integrity_test.rs` 的格式面、`tests/checkpoint_test.rs` 的位点读写纯解码面；CRC32 作为外部具体函数或假设记录。
- Non-goals: checkpoint 九步协议、恢复事务分类、WAL 缓冲等待协议（MS92）；文件读写/fsync/truncate、AES-GCM 封帧与头盐配对、实际内存分配行为、后台刷盘调度；Rust 产品行为修改（对齐发现的缺陷按 M20 流程另行登记与承载）。
- Stable result: WAL 记录/帧/位点的字节级契约与错误分类稳定，事务组提交与 WAL 协议状态机可依赖该编解码契约。
- Exit criteria: 两组定理全部证明，无 `sorry`/`admit`/未批准 `axiom`，未知/截断/篡改/非法长度拒绝路径有独立定理与边界向量；记录全变体与位点分派的固定向量/属性测试接入对应 Rust 测试并通过；README 记录 CRC32 与加密封帧的外部假设、MS73 后的边界基线及不可声称范围；边界：MOD07 属抽象状态机类模块，只声明「模型在假设范围内满足定理 + 场景测试对齐」，不得声称实现已被验证，本阶段结论限于编解码与位点分类。验证：受影响目标局部构建 `lake build Formal.Wal`（本阶段覆盖编解码导入面）；完整 `lake build` 属全量验证，执行前取仓库级锁 `<git-common-dir>/full-test.lock` 并按项目 Runbook 等待策略执行；Rust 侧差分/属性对齐测试按 M19 分批、每批 `--test-threads=1`、批间串行。
- Related changes: None
- Consumes: None
- Split signals: 若记录编解码与位点解封的校验错误需要不同 oracle 或工作量超单阶段，拆分；若 MS73 改变 WAL 帧错误合同，等待其收尾；若 CRC/加密外部实现无法作为明确假设，停止并回报。
