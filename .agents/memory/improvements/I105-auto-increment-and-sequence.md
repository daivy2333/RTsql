# I105 自增主键与序列

- **方向**：按表的自增计数器，分配时原子递增。是否提供独立的序列对象、语法形态选哪一种（`AUTOINCREMENT`、`IDENTITY` 或序列）未定。计数器的持久化方式，以及回滚后已分配值是否复用，需要在需求阶段决定。
- **依据**：`src/` 内没有序列实现（`Sequence` 零命中）。现状是几种声明几种结果（2026-11-29 实测）：`AUTOINCREMENT` 被点名拒绝；`SERIAL` 被接受，列被建成字符串类型，插入整数报类型错误；`GENERATED … AS IDENTITY` 被接受，列是普通可空 INT，不插入该列时得到 NULL，带 `PRIMARY KEY` 也一样；`CREATE SEQUENCE` 走语句兜底被拒绝。`DEFAULT` 现在只在声明期接受常量（`src/parser/planner/ddl_dml.rs:106` `validate_default_value`），自增需要非常量的默认值。事务 id 分配器是原子递增的先例。
- **影响**：插入路径的默认值求值、计数器的持久化位置（目录或伴生文件）、恢复后计数器的取值。`SERIAL` 与 `IDENTITY` 被接受却不生效属于错误面缺陷，另行按 Issue 处理，不在本条范围。
- **状态**：proposed（2026-11-29 用户确认登记；未承诺实施、未排期；来源分析 `.agents/analysis/2026-11-29-engineering-directions-and-user-defined-semantics.md`「点名拒绝的放开评估」节；未参与 2026-10-19 逐项排序）
