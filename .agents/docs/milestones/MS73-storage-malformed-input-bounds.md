# MS73 存储与加密畸形输入边界

- Status: ready
- Outcome: 畸形 WAL、加密文件头 KDF 参数与目录页链在有限资源内显式失败（点名错误、页或参数），不 panic、不无界分配、不静默截断。
- Rationale: 审计发现三类持久化输入直接决定内存或 CPU 工作量，或静默截断；损坏或恶意库文件可造成 OOM、挂起或数据缺失。文件格式兼容与 server 打开任意库之前需要该边界。
- Dependencies: None
- Scope: ISS99（WAL 旧格式、新格式与密封帧长度校核文件余量与上限）；ISS100（KDF m_kib、t、p 上限与参数校验，去掉 expect，修正锁定非法参数的测试）；ISS101（目录 chain_head visited 环检测与损坏页点名，scan_chain 遇环报错而非静默 break）；声明范围内合法库行为不变，补畸形输入显式失败测试。
- Non-goals: fuzz/soak 基准；改变合法格式版本或新增格式代际；加密密钥管理与用户认证（MS76）；备份与导出（MS74）。
- Stable result: 打开或恢复畸形持久化输入不会耗尽资源或静默丢失结构，文件格式安全基线可被后续格式演进依赖。
- Exit criteria: 构造超文件余量或超上限 WAL 帧、超限 KDF 参数、目录自环与跨页环均返回显式错误，无巨量分配、panic 或静默截断；合法旧库与当前库读写回归不变；ISS99、ISS100、ISS101 处置关闭；受影响回归集按 M19 通过。
- Related changes: None
- Consumes: ISS99、ISS100、ISS101
- Split signals: 若 KDF 校验需要改变文件头格式或目录环检测需要迁移兼容规则，先与 MS74 格式代际合同合并评估；若发现其他输入边界同源问题，先登记再决定是否并入。
