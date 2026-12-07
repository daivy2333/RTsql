# 已提交删除的受损库样本（committed-tombstone fixtures）

本目录是 **change `2026-12-06-committed-tombstone-recovery`**（Iteration 000 /
Cycle 000，T1）用于复现 **ISS83** 的固定输入样本。

样本全部由**修复前**的产品构建产出的真实字节，作为固定输入提交进仓库；
`tests/recovery_committed_tombstone_test.rs` 的 `database_left_unopenable_by_old_recovery_opens`
用例在运行时把它们复制到临时目录再打开。测试**不依赖旧二进制**，也不在运行期
做任何版本 / 哈希 / 修订比对——样本只是固定输入。先例是 `tests/fixtures/legacy/`。

## 样本来源

| 项 | 值 |
|---|---|
| 旧构建 revision | `724319d`（本变更的基点，修复提交 `456c47c` 之前的 master；`src/` 与取样所用二进制的源码 `b6745a7` 只差 `55985e8` 的一行文档注释） |
| 旧构建方式 | `git clone --no-hardlinks --shared <repo> /tmp/rtsql-iss83-prefix`，在该目录 `git checkout --detach 724319d` 后 `cargo build --offline --bin rtsql`（构建在仓库之外的隔离目录，不触碰工作区） |
| 旧构建产物 | `target/iss83-damaged/rtsql-prefix`（发布二进制，构建于 2026-12-06 16:48，早于修复；没有入库，不存在时按上一行重建） |
| 工具链 | rustc 1.99.1 / cargo 1.99.1 |
| 取样现场 | `target/iss83-damaged/`（由本变更的实跑探针产生） |
| 取样时刻 | 样本在修复前二进制上**已连续两次打开失败**之后的状态 |

### 受损库的成因

样本库由以下步骤产生：同一事务内 `DELETE FROM t_map` 后以同一主键 `INSERT`
（`entry_type='ms'`、`table_name='t_items_v2'`）并提交；随后一个新会话向另一张表
`t_items` 写入一行并被 `SIGKILL`（不干净关闭）。重开时 WAL 重放重建索引，
把「已提交删除之后以同一主键重插」判成两条存活链，报
`WAL redo failed: index rebuild: table 't_map' duplicate PK across chains`
——库此后任何一次打开都失败。

修复前二进制下两次打开失败的库文件体积演进：崩溃后 `.db` 24640 字节 →
第一次打开失败后 28736 字节 → 第二次打开失败后 32832 字节（重建过程改写了
数据页与索引页；`.wal` 185 字节、`.checkpoint` 56 字节不变）。入库样本取自
第二次打开失败之后的状态。

## 样本内容清单

| 文件 | 字节 | 内容 |
|---|---|---|
| `s1.db` | 32832 | 库文件：表 `t_map`（3 列：`id` / `entry_type` / `table_name`）与 `t_items`（`id` AUTOINCREMENT / `k`） |
| `s1.wal` | 185 | 未决写入日志（崩溃会话写入 `t_items` 的那一行） |
| `s1.checkpoint` | 56 | 位点文件 |

伴生文件按主文件名定位（`s1.db` → `s1.wal` / `s1.checkpoint`），**不要改名**——
`with_extension` 按主库路径推导伴生文件。

### 各样本的预期结论（由 `tests/recovery_committed_tombstone_test.rs` 断言）

- 修复**前**：`Database::open` 返回 `Err`，消息含
  `WAL redo failed: index rebuild: table 't_map' duplicate PK across chains`；
  再次打开仍失败。
- 修复**后**：打开成功；`SELECT * FROM t_map` 恰为重插后的 1 行
  `(1, 'ms', 't_items_v2')`；`SELECT * FROM t_items` 为 1 行 `(1, 'x')`
  ——崩溃会话写入的那一行经 WAL 重放恢复。

## 再生步骤

全部在**仓库之外**的隔离目录执行（不触碰工作区现场）：

```bash
# 0) 修复前二进制。取样现场的产物没有入库，它不存在时从修复前的 master 隔离构建。
B=target/iss83-damaged/rtsql-prefix
if [ ! -x "$B" ]; then
    git clone --no-hardlinks --shared <repo> /tmp/rtsql-iss83-prefix
    git -C /tmp/rtsql-iss83-prefix checkout --detach 724319d
    (cd /tmp/rtsql-iss83-prefix && cargo build --offline --bin rtsql)
    B=/tmp/rtsql-iss83-prefix/target/debug/rtsql
fi

W=$(mktemp -d)

$B new $W/s1.db
$B $W/s1.db "CREATE TABLE t_map (id INTEGER PRIMARY KEY, entry_type TEXT NOT NULL, table_name TEXT NOT NULL); CREATE TABLE t_items (id INTEGER PRIMARY KEY AUTOINCREMENT, k TEXT NOT NULL)"
$B $W/s1.db "INSERT INTO t_map (id, entry_type, table_name) VALUES (1, 'ms', 't_items')"
$B $W/s1.db "BEGIN; DELETE FROM t_map; INSERT INTO t_map (id, entry_type, table_name) VALUES (1, 'ms', 't_items_v2'); COMMIT"

# 新会话向 t_items 写入一行后被 SIGKILL（不干净关闭）。
# 用 FIFO 让 rtsql 进程本身成为被杀目标——管道后台子 shell 的 PID 不是
# rtsql 的 PID，直接 `kill -9 $!` 杀不到它，样本就不会损坏。
mkfifo $W/fifo
( $B $W/s1.db < $W/fifo >/dev/null 2>&1 & echo $! > $W/pid )
exec 3>$W/fifo
printf "INSERT INTO t_items (k) VALUES ('x');\n" >&3
sleep 2
kill -9 $(cat $W/pid)
exec 3>&-

# 两次打开都应失败（取样点 = 第二次失败之后）
$B $W/s1.db "SELECT * FROM t_map"   # 失败：duplicate PK across chains
$B $W/s1.db "SELECT * FROM t_map"   # 失败：duplicate PK across chains

cp $W/s1.db        tests/fixtures/committed-tombstone/s1.db
cp $W/s1.wal       tests/fixtures/committed-tombstone/s1.wal
cp $W/s1.checkpoint tests/fixtures/committed-tombstone/s1.checkpoint
```

再生得到的样本与入库样本**体积一致但字节不同**——库文件头携带随机盐，
字节级复现不可得。入库样本是固定输入，不做字节比对；重新生成时以
「修复前二进制连续两次打开失败」为准入条件。

2026-12-07 按上述步骤从 `724319d` 重建 debug 二进制并实跑：生成的样本连续
两次打开失败，报错与文件体积（32832 / 185 / 56）同入库样本；修复后的二进制
打开它成功，`t_map` 与 `t_items` 的行同上。
