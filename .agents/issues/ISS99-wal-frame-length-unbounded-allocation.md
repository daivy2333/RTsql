# 畸形 WAL 帧长度直接决定分配大小，未校核文件余量或上限

- Status: open
- Filed: 2026-12-18
- Source: `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`（只读静态审计，采集 revision `6b983a2`；当前 master `f18c6bb` 代码面一致）
- Environment: Linux x86_64（WSL2）。源码核对；实际 OOM 表现未测量。

## 缺陷描述

预期：读取 WAL 帧时，帧长度必须先与文件剩余大小比较并有合理上限；畸形帧应显式报错，不触发巨量分配。

实际：旧格式 `len`、新格式 `len`、密封帧 `body_len` 直接用于 `vec![0u8; ...]`（`src/wal/reader.rs:114-125,145-154,180-190`），未对照文件剩余大小或上限。损坏或恶意构造的 WAL 头可请求巨量内存。

根因：Confirmed（源码）；实际 OOM/挂起表现未验证（Unconfirmed 运行时表现）。

## 影响

打开损坏或恶意 WAL 时进程可能巨量分配/崩溃，影响库可用性；恢复路径与远程服务打开库前需要此类边界保护。同类输入边界原则也适用于 KDF 与目录链（见 `ISS100`、`ISS101`）。

## 事件记录

None。只读审计发现，未引发已记录故障。

## 处置

同类排查：Not yet（登记时）。规划提案中归属存储与加密畸形输入边界阶段（待用户批准后更新为 scheduled → MSxx）。

2026-12-18 用户批准新路线：scheduled → MS73（待实施）。

## 证据

- `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`「资源、编码与网络」「边界与失败路径」。
- 源码：`src/wal/reader.rs:114-125`、`:145-154`、`:180-190`。
