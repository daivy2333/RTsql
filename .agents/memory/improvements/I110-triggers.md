# I110 触发器

- **方向**：`CREATE TRIGGER`：触发时机（BEFORE / AFTER × INSERT / UPDATE / DELETE）、`WHEN` 条件和触发体。定位是调用方操作的下一级：引擎在写入的特定时机自动调用操作，复用同一套注册表与提交归属。触发体是写入目录、还是每次打开时注册，未定；写入目录时加密库里的触发体是明文代码。
- **依据**：调用方操作已随 MS60 交付（`CALL` 与每次打开有效的注册表）。sqlparser 0.44 的通用方言不解析 `CREATE TRIGGER`（2026-11-29 实测报 Parse error），触发器相关的三个 `ALTER` 变体被点名拒绝（`src/parser/planner/ddl_dml.rs:2394-2405`）。触发器 DDL 的解析入口要先解决。
- **影响**：写入执行器的触发时机、触发体的持久化、与跨文件一次提交的归属、错误归属（引擎错误还是触发体错误）。
- **状态**：proposed（2026-11-29 用户确认登记；未承诺实施、未排期；来源分析 `.agents/analysis/2026-11-29-engineering-directions-and-user-defined-semantics.md`「用户定义语义」节；未参与 2026-10-19 逐项排序；2026-12-15 用户确认功能最终全量，触发器排在共享合同与临时表之后，持久化/注册形态仍待设计决定，见 `.agents/analysis/2026-12-15-product-direction-and-server-protocol.md`）
