//! change 2026-10-25-ms37-defect-ledger-closure
//! Iteration 006 / Cycle 000（T6 / T7 / T8）：DDL 提交点统一模型——
//!
//! - **T6（ISS25）**：窄化意图随事务持久化 ⇒ 崩溃重开后由恢复发布**已提交**
//!   的窄化；未提交的窄化**不**发布；发布**幂等**；checkpoint **不**丢失未
//!   发布的意图。
//! - **T7（ISS28）**：提交前失败的 DDL 其目录面变更被**补偿**（不留列定义 /
//!   列数变更）；窄化 DDL 在提交前被放弃 ⇒ 不留目录面变更。
//! - **T8（ISS29）**：同表并发的窄化 DDL 被**显式拒绝**；在途状态由带所有者
//!   令牌的每表状态承载 ⇒ 非持有者的清除不发生（读拒绝保持）；跨表并发不受
//!   影响。
//!
//! 夹具形态：独立 `TempDir` 现场（单用例自带，不依赖并行度）；真实文件库 +
//! 真实 `Database::open` + 真实文件字节 + **真实进程崩溃**（不 `close` ⇒ 不刷
//! 盘、不 checkpoint、不截断 WAL）。
//!
//! 两个注入点都是**既有**面：
//!
//! - 崩溃窗口 = `rtsql::executor::ddl_commit_window::arm_ddl_commit_window`
//!   ——真实暂停在「提交完成 → 目录应用」窗口内（不是替身）。
//! - 写盘失败 = `Database::arm_io_failure(IoFailPoint::DataWrite)`——真实
//!   I/O 失败（不是替身断言）。
//!
//! 判定全部落在 `cargo test` 内：目录面读 `Catalog`（列定义 + `column_count`），
//! 数据面读 `SELECT` 的行值与行宽。不引入身份证明机制、不建框架外判定层。
//!
//! 夹具形态的一处收窄（相对 Cycle 的 First test 文字）：源表取**三列**
//! `t(id INT PRIMARY KEY, v TEXT, w TEXT)`，被删的是**第三列** `w`。Cycle 的
//! 夹具文字写的是两列表，而 Cycle 自己的辅助断言要求「窄化后列数 == 2」与
//! 「`__columns` 少一行」——两列表删一列得到的是 1 ⇒ 与该断言矛盾。此处按
//! **断言**取三列表（删第三列 ⇒ 窄化后 2 列 2 行定义），使断言自洽。

#![cfg(feature = "network")]
use rtsql::database::Database;
use rtsql::executor::ddl_commit_window::{arm_ddl_commit_window, CommitWindowGate};
use rtsql::network::protocol::{to_response, Response};
use rtsql::result::{SqlError, SqlOutcome};
use rtsql::storage::add_column_count_flush_window::{
    arm_add_column_count_flush_window, AddColumnCountFlushGate,
};
use rtsql::storage::catalog_commit_flush_window::{
    arm_catalog_commit_flush_window, CatalogCommitFlushGate,
};
use rtsql::storage::add_column_narrowing_wait::{
    arm_add_column_narrowing_wait, disarm_add_column_narrowing_wait, AddColumnNarrowingWaitGate,
};
use rtsql::storage::data_page_write_failpoint::arm_data_page_write_failpoint;
use rtsql::storage::integrity::{check_integrity, FindingSeverity};
use rtsql::storage::page_format::{Slot, SlottedPageRef};
use rtsql::storage::{IoFailPoint, Page, PageId, TABLES_PAGE_ID};
use rtsql::transaction::IsolationLevel;
use rtsql::wal::WalRecord;
use serde_json::json;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::time::Duration;
use tempfile::TempDir;

/// 被窄化的 DDL（删第三列 `w`）。
const DROP_SQL: &str = "ALTER TABLE t DROP COLUMN w";
/// 窄化前的列数（`t` 的三列）。
const COLUMNS_BEFORE: u32 = 3;
/// 窄化后的列数。
const COLUMNS_AFTER: u32 = 2;
/// 源表预置行数——30 行让「数据面改写」全程留在同一数据页内（与既有
/// `ddl_catalog_transactional_test` 的夹具约定一致），且行数够改写未完成
/// ⇒ 放弃锚点可达。
const SOURCE_ROWS: i64 = 30;
/// 锚点观察上限——夹具失控的兜底，触发即判失败（不是产品结论）。
const ANCHOR_TIMEOUT: Duration = Duration::from_secs(10);

fn db_path(dir: &TempDir) -> PathBuf {
    dir.path().join("ddl_layout_publication.db")
}

/// 建表 + 预置源数据。
///
/// `t(id INT PRIMARY KEY, v TEXT, w TEXT)` = 窄化对象（三列）。
/// `u(id INT PRIMARY KEY, w TEXT)` = 跨表并发对照表。
async fn setup(dir: &TempDir) -> Database {
    setup_with_lock_wait(dir, None).await
}

async fn setup_with_lock_wait(dir: &TempDir, lock_wait: Option<Duration>) -> Database {
    let db = Database::open_with_lock_wait(
        &db_path(dir),
        IsolationLevel::RepeatableRead,
        None,
        lock_wait,
    )
    .await
    .unwrap();
    db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY, v TEXT, w TEXT)")
        .await
        .unwrap();
    db.execute_sql("CREATE TABLE u (id INT PRIMARY KEY, w TEXT)")
        .await
        .unwrap();
    for id in 1..=SOURCE_ROWS {
        db.execute_sql(&format!("INSERT INTO t VALUES ({id}, 'v{id}', 'w{id}')"))
            .await
            .unwrap();
    }
    db.execute_sql("INSERT INTO u VALUES (1, 'uw')")
        .await
        .unwrap();
    db
}

/// 让进程「崩溃」：停掉 WAL 写入器并丢弃库句柄——**不** `close`（不刷盘、
/// 不 checkpoint、不截断 WAL）。
async fn crash(db: Database) {
    if let Some(wal) = db.wal_buffer.as_ref() {
        wal.shutdown().await.unwrap();
    }
    drop(db);
}

/// 目录面 + 数据面形态的紧凑快照。
#[derive(Debug)]
struct Shape {
    /// 列定义（按 `column_index` 排序的列名）。
    columns: Vec<String>,
    /// 目录行广告的列数。
    column_count: u32,
    /// `SELECT *` 的行值。
    rows: Vec<Vec<serde_json::Value>>,
}

/// 目录面形态（列定义 + 广告列数）——**不读数据面**（窄化在途时读该表会被
/// 明确拒绝）。
async fn catalog_shape(db: &Database, table: &str) -> Shape {
    let mut cols = db
        .table_manager
        .catalog()
        .scan_columns(table)
        .await
        .unwrap();
    cols.sort_by_key(|c| c.column_index);
    let columns: Vec<String> = cols.into_iter().map(|c| c.column_name).collect();

    let column_count = db
        .table_manager
        .catalog()
        .scan_tables()
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.table_name == table)
        .expect("the table must have a catalog row")
        .column_count;

    Shape {
        columns,
        column_count,
        rows: Vec::new(),
    }
}

/// 数据面读（`SELECT *`）——窄化在途时该读会被**明确拒绝**（由调用方断言）。
async fn read_rows(db: &Database, table: &str) -> Vec<Vec<serde_json::Value>> {
    match to_response(db.execute_sql(&format!("SELECT * FROM {table}")).await) {
        Response::QueryResult { rows } => rows,
        other => panic!("SELECT * FROM {table} must return rows, got {other:?}"),
    }
}

/// 目录面 + 数据面形态的紧凑快照。
async fn observe(db: &Database, table: &str) -> Shape {
    let mut shape = catalog_shape(db, table).await;
    shape.rows = read_rows(db, table).await;
    shape
}

/// 把一条语句停在「提交完成 → 目录应用」窗口内。
///
/// 可观察锚点（`gate.reached()`）+ `yield_now` 轮询定位窗口。语句在锚点命中前
/// 就跑完 ⇒ 夹具失效，直接失败（不把「跑完」当成窗口）。语句在窗口内**不被
/// 推进**——调用方观测完成后 `gate.release()` 再 await 语句。
async fn park_at_commit_window<F>(mut statement: &mut Pin<Box<F>>, gate: &CommitWindowGate)
where
    F: Future<Output = Result<SqlOutcome, SqlError>>,
{
    let mut anchor = Box::pin(async {
        tokio::time::timeout(ANCHOR_TIMEOUT, async {
            loop {
                if gate.reached() {
                    return true;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the commit-window anchor must be reachable: the fixture statement did not reach it in time")
    });
    tokio::select! {
        biased;
        _ = &mut anchor => {}
        outcome = &mut statement => panic!(
            "statement finished before the commit window was reached: {outcome:?}"
        ),
    }
}

/// 锚点：活跃事务集合中出现事务 id，且其已记录版本数 ≥2 ⇒ 语句已进入数据面
/// 改写（**提交前**）。
async fn anchor_tx(db: &Database) -> Option<u64> {
    for tx_id in db.transaction_manager.active_transactions().await {
        if db.transaction_manager.get_tx_versions(tx_id).await.len() >= 2 {
            return Some(tx_id);
        }
    }
    None
}

/// 放弃一条正在执行的语句（**提交前**）：锚点命中即丢弃语句 future。
async fn abandon_statement(db: &Database, sql: &str) -> u64 {
    let mut statement = Box::pin(db.execute_sql(sql));
    let mut anchor = Box::pin(async {
        tokio::time::timeout(ANCHOR_TIMEOUT, async {
            loop {
                if let Some(tx_id) = anchor_tx(db).await {
                    return tx_id;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect(
            "the abandon anchor must be reachable: the fixture statement did not reach it in time",
        )
    });

    let tx_id = tokio::select! {
        biased;
        tx_id = &mut anchor => tx_id,
        outcome = &mut statement => panic!(
            "statement finished before the abandon anchor was reached: {outcome:?}"
        ),
    };

    drop(statement);
    tx_id
}

/// 断言：目录面已窄化（列数 2、列定义少一行、每行 2 个值、值与窄化前一致）。
fn assert_narrowed(shape: &Shape, where_: &str) {
    assert_eq!(
        shape.column_count, COLUMNS_AFTER,
        "{where_}: the catalog column count must be the narrowed count, got {shape:?}"
    );
    assert_eq!(
        shape.columns,
        vec!["id".to_string(), "v".to_string()],
        "{where_}: the dropped column must be gone from the catalog columns, got {shape:?}"
    );
    for row in &shape.rows {
        assert_eq!(
            row.len(),
            COLUMNS_AFTER as usize,
            "{where_}: every row must be narrow-width (no misaligned third field), got {row:?}"
        );
    }
    assert_eq!(
        shape.rows.len(),
        SOURCE_ROWS as usize,
        "{where_}: the narrowing must not lose rows, got {shape:?}"
    );
    for (idx, row) in shape.rows.iter().enumerate() {
        let id = idx as i64 + 1;
        assert_eq!(
            row[0],
            json!(id),
            "{where_}: row {idx} must keep its id, got {row:?}"
        );
        assert_eq!(
            row[1],
            json!(format!("v{id}")),
            "{where_}: row {idx} must keep its v value, got {row:?}"
        );
    }
}

/// 断言：目录面仍是语句执行前的形态（列数 3、列定义三行、每行 3 个值）。
fn assert_unchanged(shape: &Shape, where_: &str) {
    assert_eq!(
        shape.column_count, COLUMNS_BEFORE,
        "{where_}: the catalog column count must stay at the pre-statement count, got {shape:?}"
    );
    assert_eq!(
        shape.columns,
        vec!["id".to_string(), "v".to_string(), "w".to_string()],
        "{where_}: the catalog columns must stay at the pre-statement columns, got {shape:?}"
    );
    for row in &shape.rows {
        assert_eq!(
            row.len(),
            COLUMNS_BEFORE as usize,
            "{where_}: every row must keep the pre-statement width, got {row:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// T6：窄化意图随事务持久化 ⇒ 崩溃重开后由恢复发布已提交的窄化（ISS25）。
// ---------------------------------------------------------------------------

/// T6 / A20 + A21：崩溃重开后，**已提交**的窄化必须被恢复发布——目录列数 == 2、
/// 列定义少一行、读值不错位。
#[tokio::test]
async fn committed_narrowing_is_published_after_crash() {
    let dir = TempDir::new().unwrap();
    let db = setup(&dir).await;
    let before = observe(&db, "t").await;
    assert_unchanged(&before, "before the DDL");

    // 把窄化 DDL 停在「提交完成 → 目录应用」窗口内：数据面改写**已提交**、
    // 目录窄化**未发布**。
    let gate = arm_ddl_commit_window(&db_path(&dir));
    let mut statement = Box::pin(db.execute_sql(DROP_SQL));
    park_at_commit_window(&mut statement, &gate).await;

    // 放弃该语句（`PendingColumnDrop` 随语句析构）⇒ 目录窄化仍未发布。
    drop(statement);

    // 进程「崩溃」：不 close（不刷盘、不 checkpoint、不截断 WAL）。
    crash(db).await;

    // 重新打开 ⇒ 触发恢复。
    let db = Database::open(&db_path(&dir)).await.unwrap();
    let after = observe(&db, "t").await;
    assert_narrowed(&after, "after the crash + reopen");
}

/// MS63 Iter003（T9 / A17 恢复通道 / D13）：带 CHECK 表 DROP 被引用列，语句
/// 停在「提交完成 → 目录应用」窗口内被放弃后崩溃——重开后恢复发布必须把
/// 存活清单写入目录与布局：被删约束消失、存活约束继续拒绝违反写入、写路径
/// 无 42703 砖化（陈旧约束若驻留，任何写入都计划期点名失败）。
#[tokio::test]
async fn committed_narrowing_publishes_surviving_checks_after_crash() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    let db = Database::open(&path).await.unwrap();
    db.execute_sql(
        "CREATE TABLE t (id INT PRIMARY KEY, age INT, v INT, \
         CONSTRAINT t_age_check CHECK (age > 0), \
         CONSTRAINT t_keep_check CHECK (v > 100))",
    )
    .await
    .unwrap();
    for id in 1..=5 {
        db.execute_sql(&format!("INSERT INTO t VALUES ({id}, {id}, 150)"))
            .await
            .unwrap();
    }

    // DROP 被引用列，停窗、放弃、崩溃（不 close ⇒ WAL 意图记录未截断）。
    let gate = arm_ddl_commit_window(&path);
    let mut statement = Box::pin(db.execute_sql("ALTER TABLE t DROP COLUMN age"));
    park_at_commit_window(&mut statement, &gate).await;
    drop(statement);
    crash(db).await;

    // 重开 ⇒ 恢复发布实走（重放 Step 1.5）。
    let db = Database::open(&path).await.unwrap();

    // 目录约束节 == 存活清单：被删约束不在目录。
    let row = db
        .table_manager
        .catalog()
        .scan_tables()
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.table_name == "t")
        .expect("the table must have a catalog row");
    assert_eq!(
        row.checks.len(),
        1,
        "catalog must carry only the surviving checks, got {:?}",
        row.checks
    );
    assert_eq!(row.checks[0].name, "t_keep_check");
    assert_eq!(row.checks[0].expr, "v > 100");

    // 活布局同态。
    let meta = db.get_table("t").await.unwrap();
    assert_eq!(meta.checks.len(), 1, "layout must match the catalog checks");
    assert_eq!(meta.checks[0].name, "t_keep_check");

    // 写路径无砖化：合法行成功（陈旧 t_age_check 若驻留，此写入计划期 42703）。
    db.execute_sql("INSERT INTO t VALUES (9, 200)").await.unwrap();
    // 存活约束继续生效。
    match to_response(db.execute_sql("INSERT INTO t VALUES (10, 50)").await) {
        Response::Error { message, sqlstate } => {
            assert!(
                message.contains("t_keep_check"),
                "the surviving check must keep enforcing: {message}"
            );
            assert_eq!(sqlstate.as_deref(), Some("23514"));
        }
        other => panic!("expected surviving-check violation, got {other:?}"),
    }
}

/// T6 / A21：未提交的窄化意图**不被发布**——目录列数仍为 3、读值与语句执行前
/// 一致。
///
/// 构造方式 = 真实的窄化 DDL 路径（`alter_drop_column`）+ 真实事务 + 真实
/// WAL，但**不提交**该事务（语句在提交前被放弃）⇒ 意图记录在 WAL 里、事务未
/// 提交 ⇒ 恢复期不得发布它。
#[tokio::test]
async fn uncommitted_narrowing_is_not_published() {
    let dir = TempDir::new().unwrap();
    let db = setup(&dir).await;
    let before = observe(&db, "t").await;
    assert_unchanged(&before, "before the DDL");

    // 提交前放弃窄化 DDL ⇒ 该事务**未提交** ⇒ 意图记录在 WAL 里但未提交。
    let _tx_id = abandon_statement(&db, DROP_SQL).await;

    crash(db).await;

    let db = Database::open(&db_path(&dir)).await.unwrap();
    let after = observe(&db, "t").await;
    assert_unchanged(
        &after,
        "after the crash + reopen of an uncommitted narrowing",
    );
}

/// T6 / A22：发布的**幂等性**——恢复期连续两次发布（两次重开，意图记录仍在
/// WAL 里）⇒ 目录列数与列定义与只发布一次**相同**（列行**不得**被误删）。
#[tokio::test]
async fn publication_is_idempotent_across_repeated_recoveries() {
    let dir = TempDir::new().unwrap();
    let db = setup(&dir).await;

    let gate = arm_ddl_commit_window(&db_path(&dir));
    let mut statement = Box::pin(db.execute_sql(DROP_SQL));
    park_at_commit_window(&mut statement, &gate).await;
    drop(statement);

    // 第一次重开 ⇒ 恢复期发布一次。
    crash(db).await;
    let db = Database::open(&db_path(&dir)).await.unwrap();
    let first = observe(&db, "t").await;
    assert_narrowed(&first, "after the first crash + reopen");

    // 第二次重开（不 close ⇒ WAL 未截断 ⇒ 意图记录仍在）⇒ 恢复期再发布一次。
    crash(db).await;
    let db = Database::open(&db_path(&dir)).await.unwrap();
    let second = observe(&db, "t").await;
    assert_narrowed(&second, "after the second crash + reopen");
    assert_eq!(
        first.columns, second.columns,
        "the repeated publication must not delete a column row by mistake"
    );
}

/// T6 / A23（M5）：「已提交但未发布」状态下做过 checkpoint 之后，崩溃重开
/// **仍**发布该窄化。
#[tokio::test]
async fn checkpoint_does_not_lose_unpublished_narrowing() {
    let dir = TempDir::new().unwrap();
    let db = setup(&dir).await;

    let gate = arm_ddl_commit_window(&db_path(&dir));
    let mut statement = Box::pin(db.execute_sql(DROP_SQL));
    park_at_commit_window(&mut statement, &gate).await;

    // 在「已提交但未发布」窗口内做一次 checkpoint——未发布的意图不得随 WAL
    // 截断丢失。
    db.checkpoint().await.unwrap();

    // 直接崩溃（**不放行**语句 ⇒ 语句的正常路径从未发布目录窄化 ⇒ 窄化只可能
    // 由 checkpoint 的发布或恢复期的发布产生）。
    drop(statement);
    crash(db).await;

    let db = Database::open(&db_path(&dir)).await.unwrap();
    let after = observe(&db, "t").await;
    assert_narrowed(&after, "after the checkpoint + crash + reopen");
}

/// T6 对照：同样的库但**不**执行窄化 ⇒ 崩溃重开后行为与既有行为逐点一致
/// （列数 3、读值一致）。
#[tokio::test]
async fn undamaged_control_survives_crash_and_reopen() {
    let dir = TempDir::new().unwrap();
    let db = setup(&dir).await;
    let before = observe(&db, "t").await;

    crash(db).await;

    let db = Database::open(&db_path(&dir)).await.unwrap();
    let after = observe(&db, "t").await;
    assert_unchanged(&after, "after the crash + reopen without any DDL");
    assert_eq!(
        before.rows, after.rows,
        "the undamaged rows must read back identically"
    );
}

// ---------------------------------------------------------------------------
// T7：提交前失败的 DDL 其目录面变更被补偿（ISS28）。
// ---------------------------------------------------------------------------

/// T7 / A24：ADD COLUMN 在**发出目录面变更之后**失败（真实写盘失败）⇒ 目录
/// 内容恢复为语句执行前的状态（列 `m` 不存在、列数不变）。
#[tokio::test]
async fn failed_add_column_is_compensated() {
    let dir = TempDir::new().unwrap();
    let db = setup(&dir).await;
    let before = observe(&db, "t").await;
    assert_unchanged(&before, "before the DDL");

    // 真实写盘失败（既有注入点）⇒ ADD COLUMN 在提交点失败。
    db.arm_io_failure(IoFailPoint::DataWrite);
    let outcome = db.execute_sql("ALTER TABLE t ADD COLUMN m INT").await;
    assert!(
        outcome.is_err(),
        "the ADD COLUMN must fail when the commit-point write fails: {outcome:?}"
    );

    // 其后一次成功刷盘（close ⇒ checkpoint ⇒ flush）——失败语句留下的目录面
    // 变更若未被补偿，此刻就会落盘。
    db.close().await.unwrap();
    drop(db);

    let db = Database::open(&db_path(&dir)).await.unwrap();
    let after = observe(&db, "t").await;
    assert_eq!(
        after.column_count, before.column_count,
        "the failed ADD COLUMN must not leave a raised column count: {after:?}"
    );
    assert_eq!(
        after.columns, before.columns,
        "the failed ADD COLUMN must not leave a new column definition: {after:?}"
    );
    assert!(
        !after.columns.contains(&"m".to_string()),
        "the failed ADD COLUMN must not leave column 'm' behind: {after:?}"
    );
}

/// T7 对照：未损坏的 ADD COLUMN 仍然成功（补偿不得误伤成功路径）。
#[tokio::test]
async fn successful_add_column_still_adds_the_column() {
    let dir = TempDir::new().unwrap();
    let db = setup(&dir).await;

    db.execute_sql("ALTER TABLE t ADD COLUMN m INT")
        .await
        .unwrap();
    db.close().await.unwrap();
    drop(db);

    let db = Database::open(&db_path(&dir)).await.unwrap();
    let after = observe(&db, "t").await;
    assert_eq!(
        after.column_count,
        COLUMNS_BEFORE + 1,
        "the successful ADD COLUMN must advertise the new count: {after:?}"
    );
    assert!(
        after.columns.contains(&"m".to_string()),
        "the successful ADD COLUMN must keep column 'm': {after:?}"
    );
}

/// MS63 Iter002 / A14（ISS28 纪律扩展面）：带 CHECK 的 ADD COLUMN 在提交点
/// 失败（真实写盘失败）⇒ 重开后**列与约束均不泄漏**——约束节回退先于列数
/// 降级；引用不存在列 `m` 的陈旧约束若驻留表行，对 `t` 的任何写入都会计划期
/// 42703 失败（砖化面）⇒ 此处以「不带 `m` 的合法写入照常成功」为不泄漏的
/// 行为判定。
#[tokio::test]
async fn failed_add_column_with_check_leaks_no_constraint() {
    let dir = TempDir::new().unwrap();
    let db = setup(&dir).await;
    let before = observe(&db, "t").await;
    assert_unchanged(&before, "before the DDL");

    // 真实写盘失败（既有注入点）⇒ 带 CHECK 的 ADD COLUMN 在提交点失败。
    // 无 DEFAULT：存量行新列为 NULL（Unknown 满足）⇒ 校验门放行，语句推进
    // 到提交点消费注入（带 DEFAULT 0 + `m > 0` 会在存量行校验门零副作用
    // 失败、注入不被消费）。
    db.arm_io_failure(IoFailPoint::DataWrite);
    let outcome = db
        .execute_sql("ALTER TABLE t ADD COLUMN m INT CHECK (m > 0)")
        .await;
    assert!(
        outcome.is_err(),
        "the ADD COLUMN must fail when the commit-point write fails: {outcome:?}"
    );

    // 其后一次成功刷盘（close ⇒ checkpoint ⇒ flush）——失败语句留下的目录面
    // 变更（列行 / 列数 / 约束节）若未被补偿，此刻就会落盘。
    db.close().await.unwrap();
    drop(db);

    let db = Database::open(&db_path(&dir)).await.unwrap();
    let after = observe(&db, "t").await;
    assert_eq!(
        after.column_count, before.column_count,
        "the failed ADD COLUMN must not leave a raised column count: {after:?}"
    );
    assert!(
        !after.columns.contains(&"m".to_string()),
        "the failed ADD COLUMN must not leave column 'm' behind: {after:?}"
    );
    // 约束未泄漏：不带 `m` 的合法写入照常成功（陈旧约束驻留时会计划期点名
    // 失败——砖化面）。
    db.execute_sql("INSERT INTO t VALUES (99, 'v99', 'w99')")
        .await
        .unwrap();
}

/// T7 / A25：窄化 DDL 在**提交前**被放弃 ⇒ 不留任何目录面变更（重开后列数与
/// 列定义 == 语句执行前的值）。
#[tokio::test]
async fn abandoned_narrowing_ddl_leaves_no_catalog_change() {
    let dir = TempDir::new().unwrap();
    let db = setup(&dir).await;
    let before = observe(&db, "t").await;
    assert_unchanged(&before, "before the DDL");

    // 提交前放弃窄化 DDL。
    let _tx_id = abandon_statement(&db, DROP_SQL).await;

    crash(db).await;

    let db = Database::open(&db_path(&dir)).await.unwrap();
    let after = observe(&db, "t").await;
    assert_unchanged(&after, "after the abandoned narrowing + crash + reopen");
}

// ---------------------------------------------------------------------------
// T8：同表并发的窄化 DDL 被显式拒绝（ISS29）。
// ---------------------------------------------------------------------------

/// T8 / A26 + A27：同表并发的窄化 DDL 被**显式拒绝**（错误点名该表）；拒绝
/// **不**清掉第一条的在途读拒绝；跨表并发 DDL **不受影响**。
#[tokio::test]
async fn concurrent_same_table_ddl_is_refused() {
    let dir = TempDir::new().unwrap();
    let db = setup(&dir).await;

    // 第一条窄化 DDL 停在「提交完成 → 目录应用」窗口内（持有该表的在途令牌）。
    let gate = arm_ddl_commit_window(&db_path(&dir));
    let mut statement = Box::pin(db.execute_sql("ALTER TABLE t DROP COLUMN v"));
    park_at_commit_window(&mut statement, &gate).await;

    // 同表的第二条窄化 DDL ⇒ 必须被显式拒绝。
    match db.execute_sql("ALTER TABLE t DROP COLUMN w").await {
        Err(err) => {
            let message = err.to_string();
            assert!(
                message.contains("'t'"),
                "the refusal must name the table, got: {message}"
            );
            assert!(
                message.contains("refused") || message.contains("in-flight"),
                "the refusal must say the concurrent narrowing DDL is refused, got: {message}"
            );
        }
        Ok(other) => panic!(
            "the concurrent same-table narrowing DDL must be refused; it returned: {other:?}"
        ),
    }

    // 拒绝**不**得清掉第一条的在途窄化状态 ⇒ 读该表仍被明确拒绝。
    match db.execute_sql("SELECT * FROM t").await {
        Err(err) => {
            let message = err.to_string();
            assert!(
                message.contains("'t'"),
                "the read refusal must name the table being modified, got: {message}"
            );
        }
        Ok(SqlOutcome::Rows { rows, .. }) => panic!(
            "reading a table whose DROP COLUMN rewrite is in flight must still be refused; \
             the read returned misaligned rows instead: {rows:?}"
        ),
        Ok(other) => panic!(
            "reading a table whose DROP COLUMN rewrite is in flight must still be refused; got {other:?}"
        ),
    }

    // 被拒绝的第二条 DDL **不留目录面变更**。
    let during = catalog_shape(&db, "t").await;
    assert_unchanged(&during, "while the first narrowing is in flight");

    // 跨表并发 DDL 不受影响（令牌按表隔离）。
    db.execute_sql("ALTER TABLE u DROP COLUMN w")
        .await
        .expect("the cross-table narrowing DDL must not be refused");

    // 放行 ⇒ 第一条正常走完（目录窄化生效）。
    gate.release();
    let outcome = statement.await;
    assert!(
        outcome.is_ok(),
        "the first DROP COLUMN must succeed after the window is released: {outcome:?}"
    );

    let after = observe(&db, "t").await;
    assert_eq!(
        after.column_count, COLUMNS_AFTER,
        "the completed narrowing must advertise the narrowed count: {after:?}"
    );
    assert_eq!(
        after.columns,
        vec!["id".to_string(), "w".to_string()],
        "the completed narrowing must drop column 'v': {after:?}"
    );
}

/// 把加列停在列数刷盘成功之后、提交决定之前。
///
/// 锚点是暂停点的 `reached`。语句先结束则夹具失败。语句停住后不继续推进，
/// 调用方丢弃或放行。
async fn park_at_add_column_count_flush<F>(
    statement: &mut Pin<Box<F>>,
    gate: &AddColumnCountFlushGate,
) where
    F: Future<Output = Result<SqlOutcome, SqlError>>,
{
    let mut anchor = Box::pin(async {
        tokio::time::timeout(ANCHOR_TIMEOUT, async {
            loop {
                if gate.reached() {
                    return true;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect(
            "the add-column flush anchor must be reachable: the fixture statement did not reach it in time",
        )
    });
    tokio::select! {
        biased;
        _ = &mut anchor => {}
        outcome = &mut *statement => panic!(
            "statement finished before the add-column flush window was reached: {outcome:?}"
        ),
    }
}

/// 列数刷盘已经成功、结果还没交回时放弃加列：不 `close`，崩溃再打开后新列不可见，
/// 列数回到语句前。
#[tokio::test]
async fn abandoned_add_column_during_count_flush_is_not_durable() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("add_column_flush_abandon.db");
    let db = Database::open(&path).await.unwrap();
    db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY, v INT)")
        .await
        .unwrap();
    db.execute_sql("INSERT INTO t VALUES (1, 1)").await.unwrap();
    let before = catalog_shape(&db, "t").await;

    let gate = arm_add_column_count_flush_window(&path);
    let mut statement = Box::pin(db.execute_sql("ALTER TABLE t ADD COLUMN m INT"));
    park_at_add_column_count_flush(&mut statement, &gate).await;

    drop(statement);
    gate.release();

    // 10 秒是这次等待的上限。到点后仍崩溃重开，到点本身不是夹具失败。
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let shape = catalog_shape(&db, "t").await;
        if shape.column_count == before.column_count
            && !shape.columns.iter().any(|name| name == "m")
        {
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            break;
        }
        tokio::task::yield_now().await;
    }

    crash(db).await;

    let db = Database::open(&path).await.unwrap();
    let after = catalog_shape(&db, "t").await;
    assert_eq!(
        after.column_count, before.column_count,
        "reopen after an abandoned ADD COLUMN must keep the pre-statement column count, got {after:?}"
    );
    assert!(
        !after.columns.iter().any(|name| name == "m"),
        "reopen after an abandoned ADD COLUMN must not keep column 'm', got {after:?}"
    );
}

/// 把同表加列停在写目录之前的等待暂停点。语句先结束则夹具失败。
async fn park_until_add_column_narrowing_wait<F>(
    statement: &mut Pin<Box<F>>,
    gate: &AddColumnNarrowingWaitGate,
) where
    F: Future<Output = Result<SqlOutcome, SqlError>>,
{
    let mut anchor = Box::pin(async {
        tokio::time::timeout(ANCHOR_TIMEOUT, async {
            loop {
                if gate.reached_count() >= 1 {
                    return true;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the add-column narrowing-wait anchor must be reachable: the fixture statement did not reach it in time")
    });
    tokio::select! {
        biased;
        _ = &mut anchor => {}
        outcome = &mut *statement => panic!(
            "statement finished before the add-column narrowing wait was reached: {outcome:?}"
        ),
    }
}

/// 加列 future 与一次 `yield_now` 竞争。future 已经完成则失败。
async fn assert_add_column_still_waiting<F>(statement: &mut Pin<Box<F>>)
where
    F: Future<Output = Result<SqlOutcome, SqlError>>,
{
    tokio::select! {
        biased;
        outcome = &mut *statement => panic!(
            "ADD COLUMN finished while the same-table narrowing is still in flight: {outcome:?}"
        ),
        _ = tokio::task::yield_now() => {}
    }
}

fn sort_rows_by_id(mut rows: Vec<Vec<serde_json::Value>>) -> Vec<Vec<serde_json::Value>> {
    rows.sort_by(|left, right| {
        left.first()
            .and_then(serde_json::Value::as_i64)
            .cmp(&right.first().and_then(serde_json::Value::as_i64))
    });
    rows
}

fn assert_column_m_after_drop(shape: &Shape, where_: &str) {
    assert_eq!(
        shape.column_count, COLUMNS_BEFORE,
        "{where_}: the column count must stay 3, got {shape:?}"
    );
    assert_eq!(
        shape.columns,
        vec!["id".to_string(), "v".to_string(), "m".to_string()],
        "{where_}: columns must be id, v, m, got {shape:?}"
    );
    assert!(
        !shape.columns.iter().any(|name| name == "w"),
        "{where_}: column w must be gone, got {shape:?}"
    );
    let rows = sort_rows_by_id(shape.rows.clone());
    assert_eq!(
        rows.len(),
        SOURCE_ROWS as usize,
        "{where_}: row count must stay {SOURCE_ROWS}, got {shape:?}"
    );
    for row in &rows {
        let id = row[0]
            .as_i64()
            .unwrap_or_else(|| panic!("{where_}: id must be an integer, got {row:?}"));
        assert_eq!(
            row,
            &vec![json!(id), json!(format!("v{id}")), serde_json::Value::Null,],
            "{where_}: row {id} must be id, v{{id}}, null, got {row:?}"
        );
    }
}

/// 删列停在提交窗口时，同表加列等待而不改目录；放行后发布的是取得令牌时的布局，
/// 加列再追加。进程内 `SELECT` 与关闭再打开一致。
#[tokio::test]
async fn add_column_waits_out_inflight_narrowing_and_reopen_matches() {
    let dir = TempDir::new().unwrap();
    let db = setup(&dir).await;
    let before = catalog_shape(&db, "t").await;
    assert_eq!(
        before.columns,
        vec!["id".to_string(), "v".to_string(), "w".to_string()],
        "setup must leave columns id, v, w, got {before:?}"
    );
    assert_eq!(
        before.column_count, COLUMNS_BEFORE,
        "setup column count, got {before:?}"
    );

    db.execute_sql("CREATE TABLE s (id INT PRIMARY KEY)")
        .await
        .unwrap();

    let drop_gate = arm_ddl_commit_window(&db_path(&dir));
    let mut drop_statement = Box::pin(db.execute_sql(DROP_SQL));
    park_at_commit_window(&mut drop_statement, &drop_gate).await;

    let wait_gate = arm_add_column_narrowing_wait(&db_path(&dir));
    let mut add_statement = Box::pin(db.execute_sql("ALTER TABLE t ADD COLUMN m INT"));
    park_until_add_column_narrowing_wait(&mut add_statement, &wait_gate).await;

    let during = catalog_shape(&db, "t").await;
    assert_eq!(
        during.column_count, before.column_count,
        "catalog count changed before either pause was released: {during:?}"
    );
    assert_eq!(
        during.columns, before.columns,
        "catalog columns changed before either pause was released: {during:?}"
    );

    match db.execute_sql("SELECT * FROM t").await {
        Err(err) => {
            let message = err.to_string();
            assert!(
                message.contains("'t'"),
                "the in-flight read refusal must name table t, got: {message}"
            );
        }
        Ok(other) => {
            panic!("SELECT * FROM t must be refused while the drop is in flight, got {other:?}")
        }
    }

    db.execute_sql("ALTER TABLE u ADD COLUMN extra INT")
        .await
        .expect("ADD COLUMN on table u must succeed while t is narrowing");
    let after_other = catalog_shape(&db, "t").await;
    assert_eq!(
        after_other.column_count, before.column_count,
        "u's ADD COLUMN changed t's column count: {after_other:?}"
    );
    assert_eq!(
        after_other.columns, before.columns,
        "u's ADD COLUMN changed t's columns: {after_other:?}"
    );

    wait_gate.release();
    let mut second = Box::pin(async {
        tokio::time::timeout(ANCHOR_TIMEOUT, async {
            loop {
                if wait_gate.reached_count() >= 2 {
                    return;
                }
                let shape = catalog_shape(&db, "t").await;
                if shape.column_count != before.column_count || shape.columns != before.columns {
                    panic!(
                        "t's catalog changed while waiting for the second add-column pause: {shape:?}"
                    );
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the second add-column narrowing wait must be reached before the anchor timeout")
    });
    tokio::select! {
        biased;
        _ = &mut second => {}
        outcome = &mut add_statement => panic!(
            "ADD COLUMN finished before the second narrowing wait: {outcome:?}"
        ),
    }
    drop(second);

    disarm_add_column_narrowing_wait(&db_path(&dir));
    wait_gate.release();
    tokio::task::yield_now().await;

    assert_add_column_still_waiting(&mut add_statement).await;

    db.execute_sql("ALTER TABLE s ADD COLUMN extra INT")
        .await
        .expect("ADD COLUMN on table s must succeed before the drop is released");
    assert_add_column_still_waiting(&mut add_statement).await;
    let still = catalog_shape(&db, "t").await;
    assert_eq!(
        still.column_count, before.column_count,
        "t's catalog count changed before the drop was released: {still:?}"
    );
    assert_eq!(
        still.columns, before.columns,
        "t's catalog columns changed before the drop was released: {still:?}"
    );

    drop_gate.release();
    let drop_outcome = drop_statement.await;
    assert!(
        drop_outcome.is_ok(),
        "DROP COLUMN must succeed after the commit window is released: {drop_outcome:?}"
    );
    match add_statement.await {
        Ok(SqlOutcome::AffectedRows(0)) => {}
        other => panic!(
            "ADD COLUMN must succeed with affected rows 0 after the narrowing clears: {other:?}"
        ),
    }

    let live = observe(&db, "t").await;
    assert_column_m_after_drop(&live, "in-process read");
    db.close().await.unwrap();
    drop(db);
    let reopened = Database::open(&db_path(&dir)).await.unwrap();
    let restored = observe(&reopened, "t").await;
    assert_column_m_after_drop(&restored, "reopen");
    assert_eq!(
        sort_rows_by_id(live.rows.clone()),
        sort_rows_by_id(restored.rows),
        "in-process rows and reopened rows must match"
    );
}

/// T9（ISS111 / D9）：默认 RR/RC 的 auto-commit DDL 取共享写闸门——在途 DDL
/// 仍阻塞 auto-commit DML 与显式事务首写（零预算 `DatabaseLocked`，无
/// SQLSTATE）；显式事务独占持有期间 auto-commit DDL 同样按预算等待，终结后
/// 重试成功。
#[tokio::test]
async fn ddl_shared_gate_blocks_dml_explicit_tx() {
    let dir = TempDir::new().unwrap();
    let db = setup_with_lock_wait(&dir, Some(Duration::ZERO)).await;

    let gate = arm_ddl_commit_window(&db_path(&dir));
    let mut ddl = Box::pin(db.execute_sql(DROP_SQL));
    park_at_commit_window(&mut ddl, &gate).await;

    let blocked_insert = db
        .execute_sql("INSERT INTO u VALUES (2, 'uw2')")
        .await
        .expect_err("auto-commit DML must wait behind an in-flight DDL gate");
    assert!(
        blocked_insert.message.contains("database is locked"),
        "gate timeout must keep the DatabaseLocked text, got {blocked_insert:?}"
    );
    assert_eq!(
        blocked_insert.sqlstate, None,
        "DatabaseLocked carries no SQLSTATE, got {blocked_insert:?}"
    );

    let tx = db.begin().await.unwrap();
    let blocked_tx_write = db
        .execute_in_tx("INSERT INTO u VALUES (2, 'uw2')", &tx)
        .await
        .expect_err("explicit-transaction first write must wait behind an in-flight DDL gate");
    assert!(
        blocked_tx_write.message.contains("database is locked"),
        "explicit tx gate timeout must keep the DatabaseLocked text, got {blocked_tx_write:?}"
    );
    assert_eq!(
        blocked_tx_write.sqlstate, None,
        "DatabaseLocked carries no SQLSTATE, got {blocked_tx_write:?}"
    );
    db.rollback(tx).await.expect("rollback after gate timeout");

    gate.release();
    ddl.await
        .expect("the in-flight DROP COLUMN must complete after release");

    db.execute_sql("INSERT INTO u VALUES (2, 'uw2')")
        .await
        .expect("retry after the DDL gate releases must succeed");

    let tx1 = db.begin().await.unwrap();
    db.execute_in_tx("UPDATE u SET w = 'held' WHERE id = 1", &tx1)
        .await
        .expect("explicit transaction first write must acquire the exclusive gate");
    let blocked_ddl = db
        .execute_sql("ALTER TABLE u ADD COLUMN extra INT")
        .await
        .expect_err("auto-commit DDL must wait behind an exclusive gate holder");
    assert!(
        blocked_ddl.message.contains("database is locked"),
        "gate timeout must keep the DatabaseLocked text, got {blocked_ddl:?}"
    );
    assert_eq!(
        blocked_ddl.sqlstate, None,
        "DatabaseLocked carries no SQLSTATE, got {blocked_ddl:?}"
    );
    db.rollback(tx1)
        .await
        .expect("rollback must release the gate");
    db.execute_sql("ALTER TABLE u ADD COLUMN extra INT")
        .await
        .expect("retry after the explicit transaction releases must succeed");
}

/// T9（ISS111 / D9 同源）：在途窄化期间 `CREATE INDEX` 回填命中
/// `ensure_readable` 点名拒绝，而不是被全局写闸门 `DatabaseLocked` 提前拦截。
#[tokio::test]
async fn create_index_during_inflight_narrowing_is_refused_by_narrowing() {
    let dir = TempDir::new().unwrap();
    let db = setup_with_lock_wait(&dir, Some(Duration::ZERO)).await;

    let gate = arm_ddl_commit_window(&db_path(&dir));
    let mut drop_statement = Box::pin(db.execute_sql(DROP_SQL));
    park_at_commit_window(&mut drop_statement, &gate).await;

    match db.execute_sql("CREATE INDEX idx_t_v ON t (v)").await {
        Err(err) => {
            let message = err.to_string();
            assert!(
                message.contains("'t'")
                    && message.contains("in-flight")
                    && message.contains("read refused"),
                "CREATE INDEX during in-flight narrowing must be refused by the narrowing reader guard, got: {message}"
            );
        }
        Ok(other) => panic!(
            "CREATE INDEX during in-flight narrowing must be refused, got {other:?}"
        ),
    }

    gate.release();
    drop_statement
        .await
        .expect("the in-flight DROP COLUMN must complete after release");
    db.execute_sql("CREATE INDEX idx_t_v ON t (v)")
        .await
        .expect("CREATE INDEX must succeed once the narrowing completes");
}

/// T9（ISS111 / D9 同源）：在途窄化期间 `ALTER TABLE ADD CONSTRAINT` 的存量
/// 校验命中 `ensure_readable` 点名拒绝；放行后重试成功。
#[tokio::test]
async fn add_constraint_during_inflight_narrowing_is_refused_by_narrowing() {
    let dir = TempDir::new().unwrap();
    let db = setup_with_lock_wait(&dir, Some(Duration::ZERO)).await;

    let gate = arm_ddl_commit_window(&db_path(&dir));
    let mut drop_statement = Box::pin(db.execute_sql(DROP_SQL));
    park_at_commit_window(&mut drop_statement, &gate).await;

    match db
        .execute_sql("ALTER TABLE t ADD CONSTRAINT id_positive CHECK (id > 0)")
        .await
    {
        Err(err) => {
            let message = err.to_string();
            assert!(
                message.contains("'t'")
                    && message.contains("in-flight")
                    && message.contains("read refused"),
                "ADD CONSTRAINT during in-flight narrowing must be refused by the narrowing reader guard, got: {message}"
            );
        }
        Ok(other) => panic!("ADD CONSTRAINT during in-flight narrowing must be refused, got {other:?}"),
    }

    gate.release();
    drop_statement
        .await
        .expect("the in-flight DROP COLUMN must complete after release");
    db.execute_sql("ALTER TABLE t ADD CONSTRAINT id_positive CHECK (id > 0)")
        .await
        .expect("ADD CONSTRAINT must succeed once the narrowing completes");
}

/// T9（ISS111 / D9 同源）：在途窄化期间 `DROP CONSTRAINT` 停在同表窄化等待
/// 锚点、目录不变；放行后两条 DDL 均成功且约束已移除。
#[tokio::test]
async fn drop_constraint_waits_out_inflight_narrowing() {
    let dir = TempDir::new().unwrap();
    let db = setup_with_lock_wait(&dir, Some(Duration::ZERO)).await;
    db.execute_sql("ALTER TABLE t ADD CONSTRAINT id_positive CHECK (id > 0)")
        .await
        .expect("fixture CHECK must be added before the narrowing");

    let drop_gate = arm_ddl_commit_window(&db_path(&dir));
    let mut drop_statement = Box::pin(db.execute_sql(DROP_SQL));
    park_at_commit_window(&mut drop_statement, &drop_gate).await;
    let before = catalog_shape(&db, "t").await;

    let wait_gate = arm_add_column_narrowing_wait(&db_path(&dir));
    let mut constraint_statement =
        Box::pin(db.execute_sql("ALTER TABLE t DROP CONSTRAINT id_positive"));
    park_until_add_column_narrowing_wait(&mut constraint_statement, &wait_gate).await;

    let during = catalog_shape(&db, "t").await;
    assert_eq!(
        during.column_count, before.column_count,
        "catalog column count changed while DROP CONSTRAINT waits: {during:?}"
    );
    assert_eq!(
        during.columns, before.columns,
        "catalog columns changed while DROP CONSTRAINT waits: {during:?}"
    );

    disarm_add_column_narrowing_wait(&db_path(&dir));
    drop_gate.release();
    wait_gate.release();
    drop_statement
        .await
        .expect("the in-flight DROP COLUMN must complete after release");
    constraint_statement
        .await
        .expect("DROP CONSTRAINT must complete once the narrowing clears");

    let after = catalog_shape(&db, "t").await;
    assert_eq!(
        after.column_count, COLUMNS_AFTER,
        "the narrowed column count must hold after both DDLs complete: {after:?}"
    );
    assert_eq!(
        after.columns,
        vec!["id".to_string(), "v".to_string()],
        "the narrowed columns must be id, v: {after:?}"
    );
    db.execute_sql("INSERT INTO t VALUES (0, 'v0')")
        .await
        .expect("the dropped constraint must no longer reject id = 0");
}

// ---------------------------------------------------------------------------
// fix-batch-call-arg-and-drop-rewrite Iter001（T4，ISS61）：DROP COLUMN 目录
// 发布重跑幂等收敛 + ISS62/ISS63 防呆 RED + v1 兼容锚。
//
// W3b 用新注入点 `arm_data_page_write_failpoint`（第 N 次数据页写失败）确定性
// 构造「先落盘后失败」窗；W2 用既有一次性 `IoFailPoint::DataWrite` 落在约束节
// append 的分配页写零；ISS63 用既有 `IoFailPoint::WalFsync` 夹具形态到达
// checkpoint「刷脏完成、fsync 未完成」窗（该窗自身是 proposal 明确不做项，
// 这里只作到达 ISS63 前置态的测试工具）。全部断言目标行为——实现前为 RED。
// ---------------------------------------------------------------------------

/// W3b 布防阈值：第 N 次数据页写失败（固定夹具下的实测常量，钉住程序见
/// Act Response——从 1 起逐次上调实跑取「重开重跑产生损坏」的确定 N）。
const W3B_FAIL_ON_WRITE: u32 = 2;

/// W2 会话 1 灌 `__tables` 链的填充表数（固定夹具下的实测常量，同 N 纪律
/// 钉住：含牺牲表槽位回吐后的页 0 算术，88 张溢出换页、87 张时尾页剩余
/// 落进 [0,64) 窗口——夹具锚显式校验）。t 的更新副本所需由长 PK 名抬高到
/// ~70 字节。
const W2_FILLER_TABLES: usize = 87;

/// W2 夹具表的长 PK 列名——抬高 t 行（含约束节更新副本）的序列化长度，
/// 使「填充行步长 < t 副本所需」成立：链尾页剩余空间 < 36 < t 副本所需
/// ⇒ 约束节 append 必走「分配新页 + 写零」。
const W2_PK: &str = "primary_key_column_with_long_name";

/// `check_integrity` error 级发现为零。
async fn assert_integrity_clean(db: &Database, where_: &str) {
    let report = check_integrity(&db.buffer_pool, &db.table_manager)
        .await
        .expect("check_integrity must complete");
    assert_eq!(
        report.error_count(),
        0,
        "{where_}: integrity must be clean, got {:?}",
        report
            .findings
            .iter()
            .filter(|f| f.severity == FindingSeverity::Error)
            .collect::<Vec<_>>()
    );
}

/// W3b/ISS62 共用的提交态现场：`t(id INT PRIMARY KEY, v INT, w INT UNIQUE)`
/// + 30 行（v = id*2、w = id*10），close 让行落盘、WAL 截断。30 行沿用本
/// 文件夹具约定——数据面改写全程留在同一数据页内。
async fn unique_table_committed(dir: &TempDir) {
    let db = Database::open(&db_path(dir)).await.unwrap();
    db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY, v INT, w INT UNIQUE)")
        .await
        .unwrap();
    for id in 1..=SOURCE_ROWS {
        db.execute_sql(&format!(
            "INSERT INTO t VALUES ({id}, {}, {})",
            id * 2,
            id * 10
        ))
        .await
        .unwrap();
    }
    db.close().await.unwrap();
    drop(db);
}

/// W3b 目标终态：目录 [id, w] count 2、30 行 [id, id*10]、幸存 UNIQUE 仍
/// 强制、integrity 无 error。
async fn assert_w3b_converged(db: &Database, where_: &str) {
    let shape = catalog_shape(db, "t").await;
    assert_eq!(
        shape.column_count, 2,
        "{where_}: the catalog column count must converge to the narrowed count, got {shape:?}"
    );
    assert_eq!(
        shape.columns,
        vec!["id".to_string(), "w".to_string()],
        "{where_}: the catalog columns must converge to [id, w], got {shape:?}"
    );
    let rows = sort_rows_by_id(read_rows(db, "t").await);
    assert_eq!(
        rows.len(),
        SOURCE_ROWS as usize,
        "{where_}: the rerun must not lose rows, got {rows:?}"
    );
    for (idx, row) in rows.iter().enumerate() {
        let id = idx as i64 + 1;
        assert_eq!(
            row,
            &vec![json!(id), json!(id * 10)],
            "{where_}: row {idx} must be [id, w] with its committed values, got {row:?}"
        );
    }
    // 幸存 UNIQUE 仍强制：重复 w 值拒绝（零副作用——行集不变）。
    match to_response(db.execute_sql("INSERT INTO t VALUES (999, 100)").await) {
        Response::Error { message, .. } => {
            assert!(
                message.contains("Duplicate key"),
                "{where_}: the surviving UNIQUE on w must keep enforcing, got: {message}"
            );
        }
        other => panic!(
            "{where_}: a duplicate w value must be rejected after convergence, got {other:?}"
        ),
    }
    assert_integrity_clean(db, where_).await;
}

/// `__tables` 链尾页与其剩余空闲字节（W2 夹具锚：尾页须放不下任何新目录行，
/// 约束节更新的变长副本才必走「分配新页 + 写零」路径）。
async fn tables_chain_tail_free(db: &Database) -> (u64, usize) {
    let mut current = TABLES_PAGE_ID as u64;
    loop {
        let next = db
            .buffer_pool
            .with_page_data(PageId(current), |data| {
                Ok(SlottedPageRef::new(data).header().next_page_id)
            })
            .await
            .unwrap();
        if next == 0 {
            let free = db
                .buffer_pool
                .with_page_data(PageId(current), |data| {
                    let slotted = SlottedPageRef::new(data);
                    let header = slotted.header();
                    Ok(
                        Page::PAGE_SIZE
                            - header.slot_count as usize * Slot::SIZE
                            - header.free_space_offset as usize,
                    )
                })
                .await
                .unwrap();
            return (current, free);
        }
        current = next as u64;
    }
}

/// S2.2（W3b）：第 N 次数据页写失败把 DROP COLUMN 的安装刷盘打断（语句仍
/// 成功，S2.9 keep_narrowing）→ 崩溃 → 重开重跑必须收敛目标终态。
#[tokio::test]
async fn w3b_nth_write_failure_rerun_converges_to_target_state() {
    let dir = TempDir::new().unwrap();
    unique_table_committed(&dir).await;

    // 会话 2：布防第 N 次写失败 → DROP 中途失败（语句成功返回）→ 崩溃。
    let db = Database::open(&db_path(&dir)).await.unwrap();
    arm_data_page_write_failpoint(&db_path(&dir), W3B_FAIL_ON_WRITE);
    db.execute_sql("ALTER TABLE t DROP COLUMN v")
        .await
        .expect("the DROP must return success under keep_narrowing semantics");
    crash(db).await;

    // 会话 3：重开 = Step 1.5 重跑（现状 RED：损坏/开库失败；GREEN：收敛）。
    let db = Database::open(&db_path(&dir))
        .await
        .expect("the reopen after the rerun must succeed");
    assert_w3b_converged(&db, "session 3 (after the rerun)").await;
    db.close().await.unwrap();
    drop(db);

    // 会话 4：终态持久，且布局可写（不同 w 值插入成功）。
    let db = Database::open(&db_path(&dir)).await.unwrap();
    assert_w3b_converged(&db, "session 4 (terminal state)").await;
    db.execute_sql("INSERT INTO t VALUES (1000, 9999)")
        .await
        .expect("a distinct-value insert must succeed on the converged layout");
    db.close().await.unwrap();
}

/// S2.3（W2）：CHECK 表的约束节更新走变长 append——链尾页满时
/// `allocate_page` 弹出**空闲页**并经 `write_page` 写零（新页路径只
/// `set_len` 不写；空闲页来自牺牲表 DROP 后的重开重建自由列表）——一次性
/// `DataWrite` 确定性落在此处 → 语句成功（keep_narrowing，目录表行未前进）
/// → checkpoint 通道 A 重跑必须收敛（约束节、列行、列数一致，integrity
/// clean）。现状 RED：重跑按序号盲删平移列 ⇒ 重开时 UNIQUE 根数与合格列数
/// 失配整库拒开。
#[tokio::test]
async fn w2_constraint_section_alloc_failure_converges_via_checkpoint_rerun() {
    let dir = TempDir::new().unwrap();
    // 会话 1：CHECK 表（约束引用被删列 ⇒ 存活清单变化）+ 短名填充表灌满
    // `__tables` 链尾页（87 张，实测钉住）+ 牺牲表 DROP（供给空闲页）。
    {
        let db = Database::open(&db_path(&dir)).await.unwrap();
        db.execute_sql(&format!(
            "CREATE TABLE t ({W2_PK} INT PRIMARY KEY, v INT, w INT UNIQUE, \
             CONSTRAINT t_v_check CHECK (v > 0))",
        ))
        .await
        .unwrap();
        for id in 1..=SOURCE_ROWS {
            db.execute_sql(&format!(
                "INSERT INTO t VALUES ({id}, {}, {})",
                id * 2,
                id * 10
            ))
            .await
            .unwrap();
        }
        for i in 0..W2_FILLER_TABLES {
            db.execute_sql(&format!("CREATE TABLE f{i} (id INT PRIMARY KEY)"))
                .await
                .unwrap();
        }
        // 牺牲表：建、插一行、DROP——随本次 close 的 checkpoint 持久化删除。
        // 自由列表不持久（MS07-T02）：其数据/树页在会话 2 重开时由重建归入
        // 空闲页。`allocate_page` 只有**空闲页复用**路径经 `write_page` 写零
        //（新页路径只 `set_len` 扩展）——约束节 append 弹出空闲页的写零正是
        // 一次性 DataWrite 的落点。
        db.execute_sql("CREATE TABLE sacrificial (id INT PRIMARY KEY, payload TEXT)")
            .await
            .unwrap();
        db.execute_sql("INSERT INTO sacrificial VALUES (1, 'pad')")
            .await
            .unwrap();
        db.execute_sql("DROP TABLE sacrificial")
            .await
            .unwrap();
        // 夹具锚：链尾页剩余放不下任何目录行副本（t 的约束节更新副本所需
        // 由长 PK 名抬高到 ~70 字节 > 尾页剩余 < 45 字节 ⇒ append 必分配页）。
        let (tail_page, free) = tables_chain_tail_free(&db).await;
        assert!(
            free < 64,
            "the fixture must leave the __tables tail page {tail_page} unable to take \
             another catalog row copy (free = {free} bytes)"
        );
        db.close().await.unwrap();
    }

    // 会话 2：一次性 DataWrite 落在约束节 append 的分配页写零 → 语句成功；
    // checkpoint 通道 A 重跑。
    let db = Database::open(&db_path(&dir)).await.unwrap();
    db.arm_io_failure(IoFailPoint::DataWrite);
    db.execute_sql("ALTER TABLE t DROP COLUMN v")
        .await
        .expect("the DROP must return success when the constraint-section write fails");
    db.checkpoint()
        .await
        .expect("the checkpoint rerun must succeed (GREEN: converged; RED: corrupt success)");
    crash(db).await;

    // 会话 3：重开断言收敛——列行、列数、约束节一致，无陈旧约束砖化。
    let db = Database::open(&db_path(&dir))
        .await
        .expect("the reopen after the checkpoint rerun must succeed");
    let shape = catalog_shape(&db, "t").await;
    assert_eq!(
        shape.column_count, 2,
        "the rerun must converge the column count, got {shape:?}"
    );
    assert_eq!(
        shape.columns,
        vec![W2_PK.to_string(), "w".to_string()],
        "the rerun must converge the column rows to [pk, w], got {shape:?}"
    );
    let table_row = db
        .table_manager
        .catalog()
        .scan_tables()
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.table_name == "t")
        .expect("the table must have a catalog row");
    assert!(
        table_row.checks.is_empty(),
        "the dropped check must be gone from the catalog checks, got {:?}",
        table_row.checks
    );
    let rows = sort_rows_by_id(read_rows(&db, "t").await);
    assert_eq!(rows.len(), SOURCE_ROWS as usize, "rows must survive, got {rows:?}");
    for (idx, row) in rows.iter().enumerate() {
        let id = idx as i64 + 1;
        assert_eq!(
            row,
            &vec![json!(id), json!(id * 10)],
            "row {idx} must keep its committed values, got {row:?}"
        );
    }
    // 无陈旧约束砖化：合法写入照常成功（陈旧 t_v_check 若驻留，此写入计划期
    // 42703 失败）。
    db.execute_sql("INSERT INTO t VALUES (500, 5000)")
        .await
        .expect("a legal insert must succeed (no stale check bricking)");
    assert_integrity_clean(&db, "session 3 (after the checkpoint rerun)").await;
    db.close().await.unwrap();
}

/// S2.7（ISS62 形态）：陈旧意图 × 目录已前进（发布后再 ADD COLUMN、无
/// checkpoint 崩溃）——重放不得改写、不得降列数，目录保持 [id, w, x]
/// count 3。现状 RED：按序号重放删掉序位 1 的 w、把 count 错调到 2。
#[tokio::test]
async fn stale_intent_after_catalog_advance_keeps_published_columns() {
    let dir = TempDir::new().unwrap();
    unique_table_committed(&dir).await;

    // 会话 2：DROP v 完整发布 → ADD x（提交点刷盘持久）→ 无 checkpoint 崩溃
    //（v1/v2 意图仍在 WAL）。
    let db = Database::open(&db_path(&dir)).await.unwrap();
    db.execute_sql("ALTER TABLE t DROP COLUMN v")
        .await
        .expect("the published DROP must succeed");
    db.execute_sql("ALTER TABLE t ADD COLUMN x INT")
        .await
        .expect("the ADD COLUMN must succeed");
    crash(db).await;

    // 会话 3：陈旧意图重放不得覆盖已前进的目录。
    let db = Database::open(&db_path(&dir))
        .await
        .expect("the reopen must succeed");
    let shape = catalog_shape(&db, "t").await;
    assert_eq!(
        shape.column_count, 3,
        "the stale intent must not lower the advanced column count, got {shape:?}"
    );
    assert_eq!(
        shape.columns,
        vec!["id".to_string(), "w".to_string(), "x".to_string()],
        "the stale intent must not delete a published column, got {shape:?}"
    );
    let rows = sort_rows_by_id(read_rows(&db, "t").await);
    assert_eq!(
        rows.len(),
        SOURCE_ROWS as usize,
        "rows must survive the stale-intent replay, got {rows:?}"
    );
    for (idx, row) in rows.iter().enumerate() {
        let id = idx as i64 + 1;
        assert_eq!(
            row,
            &vec![json!(id), json!(id * 10), serde_json::Value::Null],
            "row {idx} must read as [id, w, x=NULL] after the advance, got {row:?}"
        );
    }
    assert_integrity_clean(&db, "session 3 (after the stale replay)").await;
    db.close().await.unwrap();
}

/// S2.7（ISS63 形态）：陈旧意图 × 整表 DROP（经 checkpoint fsync 故障到达
/// 「脏页已刷、WAL 未截断」前置态）——重开不得被已消失表的意图阻塞。现状
/// RED：Step 1.5 对已消失表走 `get_table` → `TableNotFound` → `RedoFailed`
/// 拒开；GREEN：收敛门在触 `get_table` 之前返回，开库成功、表不存在。
///
/// 夹具取空表 `t`：DROP COLUMN 的机制见证不需要行；带行形态会把「已删表的
/// 已提交改写记录的 redo 重放」这一既有独立失败机制引入见证（redo 容忍度
/// 不在本 change 范围），空表让 RED/GREEN 都精确落在 ISS63 的机理上。
#[tokio::test]
async fn stale_intent_over_dropped_table_does_not_block_reopen() {
    let dir = TempDir::new().unwrap();
    // 会话 1：空表 t + 对照表 other（close：行落盘、WAL 截断）。
    {
        let db = Database::open(&db_path(&dir)).await.unwrap();
        db.execute_sql("CREATE TABLE t (id INT PRIMARY KEY, v INT, w INT UNIQUE)")
            .await
            .unwrap();
        db.execute_sql("CREATE TABLE other (id INT PRIMARY KEY, s TEXT)")
            .await
            .unwrap();
        db.execute_sql("INSERT INTO other VALUES (1, 'keep')")
            .await
            .unwrap();
        db.close().await.unwrap();
    }

    // 会话 2：DROP v 完整发布 → DROP TABLE t（目录删除只在池内）→ checkpoint
    // 在 fsync 步失败（脏页含目录删除已刷、WAL 未截断 → 陈旧意图仍在）。
    let db = Database::open(&db_path(&dir)).await.unwrap();
    db.execute_sql("ALTER TABLE t DROP COLUMN v")
        .await
        .expect("the published DROP must succeed");
    db.execute_sql("DROP TABLE t")
        .await
        .expect("the DROP TABLE must succeed");
    db.arm_io_failure(IoFailPoint::WalFsync);
    let err = db
        .checkpoint()
        .await
        .expect_err("the fsync fault must fail the checkpoint");
    assert!(
        err.to_string().contains("injected io failure (wal fsync)"),
        "the checkpoint must fail at the injected fsync, got: {err}"
    );
    crash(db).await;

    // 会话 3：重开成功、t 不存在、对照表完好、integrity clean。
    let db = Database::open(&db_path(&dir))
        .await
        .expect("the reopen must not be blocked by a stale intent over a dropped table");
    let names: Vec<String> = db
        .table_manager
        .catalog()
        .scan_tables()
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.table_name)
        .collect();
    assert!(
        !names.contains(&"t".to_string()),
        "the dropped table must stay dropped, got {names:?}"
    );
    match to_response(db.execute_sql("SELECT * FROM t").await) {
        Response::Error { .. } => {}
        other => panic!("the dropped table must not be queryable, got {other:?}"),
    }
    assert_eq!(
        read_rows(&db, "other").await,
        vec![vec![json!(1), json!("keep")]],
        "the untouched table must stay intact"
    );
    assert_integrity_clean(&db, "session 3 (after the dropped-table replay)").await;
    db.close().await.unwrap();
}

/// S2.8（v1 兼容锚，变更前 GREEN）：真实 DDL 走完窄化（数据面已窄、目录已
/// 发布）后，直添的 v1（0x0A）陈旧意图帧 + 已提交事务标记（wal/record.rs
/// 手拼帧先例）随崩溃保留在 WAL——重开必须照常处理 0x0A（目录已收敛 ⇒
/// 列数门幂等早退，终态不变）。v1 直添形态若不配真实 DDL，WAL 就没有数据
/// 面记录，磁盘行保持三宽而目录已窄——行读解码错位是夹具残缺，不是重放
/// 语义；真实 DDL 给出的正是历史 v1 WAL 的实际形状（改写记录 + 0x0A 意图）。
#[tokio::test]
async fn v1_intent_replay_publishes_on_clean_catalog() {
    let dir = TempDir::new().unwrap();
    unique_table_committed(&dir).await;

    // 会话 2：真实 DDL 完成窄化发布（T4 时点其自身意图即 v1）→ 再直添一条
    // v1 陈旧意图（tx 取新造的已提交事务标记）→ 崩溃（WAL 未截断）。
    let db = Database::open(&db_path(&dir)).await.unwrap();
    db.execute_sql("ALTER TABLE t DROP COLUMN v")
        .await
        .expect("the real DROP COLUMN must succeed");
    let wal = db.wal_buffer.as_ref().unwrap();
    wal.append(WalRecord::CommitTxn {
        tx_id: 4242,
        timestamp: 1,
    })
    .await;
    wal.append(WalRecord::ColumnNarrowing {
        tx_id: 4242,
        table_name: "t".to_string(),
        removed_column_index: 1,
        new_column_count: 2,
        surviving_checks: None,
    })
    .await;
    crash(db).await;

    // 会话 3：0x0A 帧照常被接受并处理——目录已收敛 ⇒ 重放幂等早退，终态
    // 不变（T5 后保持 GREEN：v2 写入面 + v1 fallback 并存，0x0A 兼容不回退）。
    let db = Database::open(&db_path(&dir))
        .await
        .expect("the v1 intent replay must handle the legacy frame");
    assert_w3b_converged(&db, "v1 replay (clean state)").await;
    db.close().await.unwrap();
}

// ===========================================================================
// MS65 Iter004 / T17（D20）：变长目录更新提交点两相刷盘中途崩溃——表行存续
// ===========================================================================

/// 中点崩溃夹具的填充表数（实测钉住，W2 常量纪律同款）：本夹具的 t 无
/// UNIQUE 节（比 W2 的 t 小），页算术随行长平移——张数把 `__tables` 链撑过
/// 页 0：t 的旧副本留在页 0（**非尾页**——旧副本页必须不是 prev_tail，否则
/// 删除页被既有提交集排除、窗口不暴露），尾页剩 <64 字节使变长副本必走
/// 「分配新页」。
const MIDPOINT_FILLER_TABLES: usize = 177;

/// 把一条语句停在目录提交点两相刷盘之间。锚点是暂停点的 `reached`；语句
/// 先结束则夹具失败。语句停住后不推进——调用方布防写失败后放行。
async fn park_at_catalog_commit_flush<F>(
    statement: &mut Pin<Box<F>>,
    gate: &CatalogCommitFlushGate,
) where
    F: Future<Output = Result<SqlOutcome, SqlError>>,
{
    let mut anchor = Box::pin(async {
        tokio::time::timeout(ANCHOR_TIMEOUT, async {
            loop {
                if gate.reached() {
                    return true;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect(
            "the catalog commit-flush anchor must be reachable: the fixture statement did not reach it in time",
        )
    });
    tokio::select! {
        biased;
        _ = &mut anchor => {}
        outcome = &mut *statement => panic!(
            "statement finished before the catalog commit-flush midpoint was reached: {outcome:?}"
        ),
    }
}

/// 变长目录更新（`ALTER TABLE ADD CONSTRAINT … CHECK` 使表行变长、新副本落
/// 新分配页）的提交点两相刷盘中途崩溃：修复前，删除旧副本的修改页属相 1
/// 「其余脏页」已写穿、新副本页与前尾链接字节未落盘 ⇒ 重开同名零副本、表
/// 定义丢失（S30 现象）。要求（D20）：重开后 t 存续——可查询、列形状不变、
/// 约束面为语句前或语句后自洽态（判据不依赖折叠方向）。
///
/// 崩溃机制：语句的目录写任务停在两相之间的暂停点上持有库文件 Arc——直接
/// drop 不 close 无法释放 advisory 锁（重开被拒），而放行走既有放弃路径会让
/// 相 2 写穿（磁盘变全提交态，不再是中点）。故停住后布防一次性
/// `IoFailPoint::DataWrite` 再放行：相 2 的首次页写**真实失败**（真实 I/O
/// 失败，不是替身断言），语句经既有错误补偿路径收尾并释放锁——磁盘现场恰
/// 为「相 1 已落盘、相 2 零落盘」= 中点崩溃。
#[tokio::test]
async fn variably_sized_catalog_update_crash_midpoint_keeps_table_row() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);

    // 会话 1：t（长 PK 名抬高变长副本所需，W2 同款）+ 短名填充表灌
    // `__tables` 链（实测钉住张数）——t 的旧副本留在页 0（非尾页），链尾页
    // 放不下任何新副本 ⇒ ADD CONSTRAINT 的变长 append 必走「分配新页」：
    // 删除页（t 旧副本所在页）≠ 提交页（新副本页 + prev_tail），两相窗成立。
    // t 保持空表（ADD CONSTRAINT 的存量行校验零行通过）。
    let db = Database::open(&path).await.unwrap();
    db.execute_sql(&format!("CREATE TABLE t ({W2_PK} INT PRIMARY KEY, v INT)"))
        .await
        .unwrap();
    for i in 0..MIDPOINT_FILLER_TABLES {
        db.execute_sql(&format!("CREATE TABLE f{i} (id INT PRIMARY KEY)"))
            .await
            .unwrap();
    }
    // 夹具锚：t 的旧副本页（页 0）不是链尾页，且链尾页剩余放不下 t 的变长
    // 副本（变长 append 必走「分配新页」）——两相窗成立的前提（删除页 ∉
    // 既有提交集 {新副本页, prev_tail}）。页号不连续：每张填充表各带一个
    // 数据页、`__columns` 链页交错分配，尾页页号随夹具算术实测，不作常量
    // 断言（W2 常量纪律：只钉判据，不钉页号）。
    let (tail_page, free) = tables_chain_tail_free(&db).await;
    assert!(
        tail_page > TABLES_PAGE_ID,
        "the fixture must push the __tables chain tail off page 0 (t's old-copy page): \
         tail page = {tail_page}"
    );
    assert!(
        free < 64,
        "the fixture must leave the __tables tail page {tail_page} unable to take \
         another catalog row copy (free = {free} bytes)"
    );

    // 布防两相之间 ⇒ ADD CONSTRAINT 的提交点刷盘停住。
    let gate = arm_catalog_commit_flush_window();
    let alter_sql =
        "ALTER TABLE t ADD CONSTRAINT big CHECK (v <> 0 OR v <> 1 OR v <> 2)".to_string();
    let mut statement = Box::pin(db.execute_sql(&alter_sql));
    park_at_catalog_commit_flush(&mut statement, &gate).await;

    // 停在两相之间（相 1 已写穿、相 2 未执行）：布防一次性 DataWrite 后放行
    // 并丢弃语句 future——相 2 首次页写真实失败（中点崩溃现场），语句经既有
    // 错误补偿路径收尾（缓冲池回退、零存储 IO）并释放 advisory 锁。
    db.arm_io_failure(IoFailPoint::DataWrite);
    drop(statement);
    crash(db).await;
    gate.release();

    // 重开（内层目录写任务收尾 + Arc/锁释放后首次打开成功 = 恢复同步信号，
    // rename_crash_before_commit_point 先例同型）：t 必须存续——可查询、列
    // 形状不变、约束面为语句前（无 big）或语句后（恰 big 一条）自洽态。
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let db = loop {
        assert!(
            std::time::Instant::now() < deadline,
            "reopen never succeeded (inner catalog task did not release the lock)"
        );
        match Database::open(&path).await {
            Ok(db) => break db,
            Err(_) => tokio::time::sleep(std::time::Duration::from_millis(50)).await,
        }
    };
    let row = db
        .table_manager
        .catalog()
        .scan_tables()
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.table_name == "t")
        .expect(
            "reopen after a crash at the catalog commit-flush midpoint must keep the target \
             table row: table 't' vanished from the catalog (the stale-copy deletion reached \
             disk while the new copy did not)",
        );
    assert_eq!(
        row.column_count, 2,
        "the surviving table row must keep its column count, got {row:?}"
    );
    let check_names: Vec<&str> = row.checks.iter().map(|c| c.name.as_str()).collect();
    assert!(
        check_names.is_empty() || check_names == vec!["big"],
        "the surviving table row must carry a self-consistent check surface (pre- or \
         post-statement), got {check_names:?}"
    );
    let mut columns: Vec<String> = db
        .table_manager
        .catalog()
        .scan_columns("t")
        .await
        .unwrap()
        .into_iter()
        .map(|c| c.column_name)
        .collect();
    columns.sort();
    assert_eq!(
        columns,
        vec![W2_PK.to_string(), "v".to_string()],
        "the surviving table must keep its column definitions, got {columns:?}"
    );
    assert_eq!(
        read_rows(&db, "t").await,
        Vec::<Vec<serde_json::Value>>::new(),
        "the surviving table must stay queryable"
    );
    db.close().await.unwrap();
}
