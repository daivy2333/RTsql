# SNAPSHOT

## 项目身份

- **名称**：RTsql（v0.2.0）
- **用途**：开源通用异步关系型数据库，以单库文件承载关系型数据；嵌入式库 API、CLI 与 server 三个入口共享同一引擎。
- **范围**：单机关系型数据库引擎；不是分布式数据库。

## 技术栈及版本

- **语言与构建**：Rust 2021 edition；Cargo（默认 features：`cli`、`network`、`crypto`）
- **异步运行时**：Tokio（rt-multi-thread、macros、sync、time、net、fs、io-util）
- **SQL 解析**：sqlparser-rs 0.44
- **序列化与并发**：serde + serde_json；dashmap、tokio-util、crc32fast、rand 0.8
- **CLI**：clap 4（derive/env）+ clap_complete 4
- **加密**：argon2 0.6（Argon2id）+ aes-gcm 0.11（AES-256-GCM）
- **CSV**：csv 1.4
- **测试与基准**：criterion.rs、tempfile、rusqlite（对比）
- **格式化与 Lint**：rustfmt、clippy

## 支持的平台和交付形态

- **交付形态**：嵌入式库 API、CLI（one-shot、交互会话与生命周期子命令）、网络服务（`rtsql serve`）
- **支持平台**：当前开发与验证 Linux x86_64；安装脚本目标 Linux / macOS；交叉构建 RISC-V 64 musl
