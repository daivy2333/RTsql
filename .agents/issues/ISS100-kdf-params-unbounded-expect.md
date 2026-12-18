# 加密 KDF 参数无上限且 derive_key 使用 expect，畸形头可导致巨量分配或 panic

- Status: open
- Filed: 2026-12-18
- Source: `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`（只读静态审计，采集 revision `6b983a2`；当前 master `f18c6bb` 代码面一致）
- Environment: Linux x86_64（WSL2）。源码核对；实际巨量分配/挂起/panic 表现未测量。

## 缺陷描述

预期：解析加密文件头时应对 Argon2 参数（`m_kib`、`t`、`p`）做上限与合法性校验，非法参数返回显式错误；派生失败不得 panic。

实际：KDF 参数允许 `m_kib` 至 `2^24`（16 GiB），`t`/`p` 无上界（`src/storage/crypto.rs:36-56`）；`derive_key` 使用 `expect`；现有单测还把 `1<<24` 断言为合法（`src/storage/crypto.rs:186-203`）。

根因：Confirmed（源码与测试）。

## 影响

畸形或恶意加密文件头可使打开库长时间占用 CPU 或巨量内存，甚至因 `expect` panic；属于畸形持久化输入的资源边界缺口（同类见 `ISS99`、`ISS101`）。

## 事件记录

None。只读审计发现，未引发已记录故障。

## 处置

同类排查：Not yet（登记时）。规划提案中归属存储与加密畸形输入边界阶段（待用户批准后更新为 scheduled → MSxx）。

2026-12-18 用户批准新路线：scheduled → MS73（待实施）。

## 证据

- `.agents/analysis/2026-12-17-business-surface-and-architecture-audit.md`「资源、编码与网络」「边界与失败路径」「测试、验证入口与影响面」。
- 源码：`src/storage/crypto.rs:36-56`、`:186-203`。
