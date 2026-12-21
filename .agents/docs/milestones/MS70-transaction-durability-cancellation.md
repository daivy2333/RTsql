# MS70 事务终局、持久化与取消合同

- Status: planned
- Outcome: 事务提交、回滚、取消、组提交与关闭路径具有明确终局（已提交、未提交或结果未知）；WAL 写盘失败不再伪装成功，写闸门在真正完成持久化与可见性更新后释放，取消不会丢失脏页或在运行期与重开恢复之间产生相反结论，BufferPool 取消安全，`close` 锁语义与文档一致。
- Rationale: MS68 的 Serializable 与后续 server 会话事务都需要可靠的提交/取消结果。审计确认写闸门提前释放、WAL 普通等待者吞失败、BufferPool 取消丢状态、组等待超时丢弃与 auto-commit 取消竞态等共享原语缺口。
- Dependencies: MS69
- Scope: ISS88（显式事务写闸门释放时机与提交可见性更新顺序）；ISS89（BufferPool 写盘 future 取消恢复与驱逐锁）；ISS90（单文件提交 WAL 写盘失败传播与检查等待结果）；ISS92（Transaction 句柄不可伪造、失败/取消回收与 Drop/RAII 语义，清理未使用状态）；ISS93（未决组等待超时、checkpoint 跳过、shutdown 刷盘失败的可观察结果合同）；ISS94（close 文件锁释放或 README 合同对齐）；ISS102（auto-commit 取消与恢复判定一致，先补确定性复现）。
- Non-goals: 显式事务 DDL 合同与 SQLSTATE 分类（MS71）；公开 API 门面收窄（MS72）；server 会话 TTL 与幂等存储（MS75）；并行多写者。
- Stable result: 提交、回滚、取消、组提交与关闭在成功返回时确有相应持久化与可见性结果，失败、取消或超时给出明确终局或结果未知；事务句柄与写闸门无泄漏。
- Exit criteria: 提交成功仅出现在 WAL 已确认持久、版本标记完成且活跃集移除后；WAL 写盘失败、BufferPool 写盘取消、提交取消与组等待超时均有确定性测试覆盖；事务句柄伪造被拒、丢弃与失败路径可回收；close 锁合同与 README 一致；ISS88、ISS89、ISS90、ISS92、ISS93、ISS94、ISS102 逐一处置关闭；受影响回归集按 M19 通过。
- Related changes: None
- Consumes: ISS88、ISS89、ISS90、ISS92、ISS93、ISS94、ISS102、ISS113
- Split signals: 若单文件取消/恢复需要新增提交暂停点或改变 WAL 帧语义，先做独立验证；BufferPool 取消修复与事务协议不共享代码时可按故障域拆分；组等待超时合同需要独立设计时拆出。
