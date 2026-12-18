# BufferPool 写盘 future 被取消时丢失 dirty/write_in_flight 状态

- Status: open
- Filed: 2026-12-18
- Source: `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`（只读静态审计，采集 revision `6b983a2`；当前 master `f18c6bb` 代码面一致）
- Environment: Linux x86_64（WSL2）。源码路径已核对；取消后实际故障形态未动态复现。

## 缺陷描述

预期：页写盘在 future 被丢弃（取消）后，页仍保留脏状态或在途状态可恢复，后续 flush 能写出最新字节，驱逐不会被卡死。

实际（源码路径）：
- `claim_dirty_for_write` 先复制页、置 `write_in_flight`、清 `dirty`，再在调用方 `await` 写盘（`src/storage/buffer_pool.rs:51-60`）。
- `evict_one` 持有 `clock_hand` 写锁跨 `await`（`:169-250`）。
- `flush_pages`/`flush_claimed` 只在错误返回路径恢复脏位（`:297-375`）；实际写盘经 `spawn_blocking`（`src/storage/file_storage.rs:1191-1254`）。
- future 被丢弃时恢复分支不执行，阻塞写不会停止，页可停在 clean + `write_in_flight`；后续 flush 跳过该页，驱逐可能卡住直至 `BufferPoolFull`，写盘失败时丢失数据。

根因：Confirmed（源码路径与取消分支缺失）。实际运行时故障形态与频率为 Inferred，审计未动态复现。

## 影响

语句/连接/任务取消或超时导致写盘 future 被丢弃时，脏页可能被误认为已落盘，后续检查点、备份或重开可能读不到最新数据；驱逐路径可能阻塞或耗尽缓冲池。

## 事件记录

None。只读审计发现，未引发已记录故障。

## 处置

同类排查：Not yet（登记时）。规划提案中归属事务终局与持久化合同阶段（待用户批准后更新为 scheduled → MSxx）。

2026-12-18 用户批准新路线：scheduled → MS70（待实施）。

## 证据

- `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`「隔离与并发」「调用链或数据流」「边界与失败路径」。
- 源码：`src/storage/buffer_pool.rs:51-60`、`:169-250`、`:297-375`；`src/storage/file_storage.rs:1191-1254`。
