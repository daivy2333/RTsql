//! change ms60-cross-file-commit Iteration 004 / Cycle 000（T12 / R7、S12、
//! S15 非 serve 段）：调用方操作——CALL 语句面与操作执行桥（auto-commit
//! 单文件全链）。
//!
//! 覆盖：S12 全链（注册 → CALL 写行经引擎门 → 查询见证 → 重开 42883）、
//! 计划期拒绝面（空注册表 / 未注册名 / arity 不符 42883；实参形态 0A000
//! 点名）、占位符实参全链（`execute_with_params` 通道）、操作内 UNIQUE
//! 违反照常上抛（引擎既有门面）、async 让出（CALL future await 点丢弃 →
//! 主库守卫登记 → 下一条写语句前回收）、`read_rows` 快照读工具集、
//! 只读会话 CALL 25006（`readonly_rejection` Call 臂）、CLI 无注册通道
//! 42883（A11——CLI 形态见证）。

#![cfg(all(feature = "network", feature = "cli"))]
use rtsql::database::{Database, OperationContext, OperationHandler};
use rtsql::{SqlError, SqlOutcome, Value};
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use tokio::sync::Notify;

/// 断言单条 SQL 成功。
async fn ok(db: &Database, sql: &str) {
    if let Err(e) = db.execute_sql(sql).await {
        panic!("{sql} must succeed: {}", e.message);
    }
}

/// 查询行集。
async fn rows(db: &Database, sql: &str) -> Vec<Vec<Value>> {
    match db.execute_sql(sql).await {
        Ok(SqlOutcome::Rows { rows, .. }) => rows,
        other => panic!("{sql} must return rows: {other:?}"),
    }
}

/// 断言错误 SQLSTATE 并回传消息（点名断言用）。
fn expect_sqlstate(err: SqlError, code: &str) -> String {
    assert_eq!(
        err.sqlstate.as_deref(),
        Some(code),
        "unexpected sqlstate, message: {}",
        err.message
    );
    err.message
}

/// 写行 handler：把两个实参按 (id, v) 写进 `table`。
fn write_two_args_handler(table: &'static str) -> OperationHandler {
    Arc::new(move |ctx: OperationContext, args: Vec<Value>| {
        Box::pin(async move {
            ctx.write_row(table, vec![args[0].clone(), args[1].clone()])
                .await
        })
    })
}

/// 写行 handler：把单个实参写进 `table` 单列。
fn write_one_arg_handler(table: &'static str) -> OperationHandler {
    Arc::new(move |ctx: OperationContext, args: Vec<Value>| {
        Box::pin(async move { ctx.write_row(table, vec![args[0].clone()]).await })
    })
}

/// 运行 rtsql 二进制并等待退出（tests/cli_test.rs `run_cli` 先例形态）。
fn run_cli(dir: &Path, args: &[&str]) -> (Option<i32>, String, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_rtsql"))
        .args(args)
        .current_dir(dir)
        .env("RTSQL_HOME", dir)
        .env_remove("RTSQL_KEY")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn rtsql binary");
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        match child.try_wait().expect("poll rtsql status") {
            Some(status) => {
                let mut stdout = String::new();
                let mut stderr = String::new();
                child
                    .stdout
                    .take()
                    .unwrap()
                    .read_to_string(&mut stdout)
                    .unwrap();
                child
                    .stderr
                    .take()
                    .unwrap()
                    .read_to_string(&mut stderr)
                    .unwrap();
                return (status.code(), stdout, stderr);
            }
            None if Instant::now() > deadline => {
                let _ = child.kill();
                panic!("rtsql did not exit within 60s");
            }
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

// ---------------------------------------------------------------------------
// S12 — 注册 → CALL 全链 → 有效期
// ---------------------------------------------------------------------------

/// S12：注册操作 → auto-commit CALL 经引擎写路径落行（AffectedRows(1)）→
/// SELECT 见行 → close 重开 → CALL 42883 点名（有效期 per-open）。
#[tokio::test]
async fn registered_operation_call_writes_via_engine_and_expires_per_open() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ops.db");
    {
        let db = Database::open(&path).await.unwrap();
        ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, v STRING)").await;
        db.register_operation("add_row", 2, write_two_args_handler("t"))
            .expect("first registration must succeed");
        // auto-commit CALL 全链：单文件既有提交路径 + AffectedRows = 写行计数。
        match db.execute_sql("CALL add_row(7, 'x')").await {
            Ok(SqlOutcome::AffectedRows(count)) => assert_eq!(count, 1, "one write_row = one row"),
            other => panic!("CALL must affect 1 row, got {other:?}"),
        }
        assert_eq!(
            rows(&db, "SELECT id, v FROM t").await,
            vec![vec![Value::Int(7), Value::String("x".to_string())]],
            "the operation's write must be visible after its statement commits"
        );
        db.close().await.unwrap();
    }
    // 重开：注册表为空（per-open 有效期）→ CALL 点名 42883。
    let db = Database::open(&path).await.unwrap();
    let message = expect_sqlstate(
        db.execute_sql("CALL add_row(8, 'y')").await.unwrap_err(),
        "42883",
    );
    assert!(
        message.contains("add_row"),
        "must name the operation: {message}"
    );
    db.close().await.unwrap();
}

/// S15（非 serve）：空注册表 CALL —— lib 形态 42883 点名。
#[tokio::test]
async fn call_with_empty_registry_is_named_42883() {
    let db = Database::open_in_memory().await.unwrap();
    let message = expect_sqlstate(
        db.execute_sql("CALL anything(1)").await.unwrap_err(),
        "42883",
    );
    assert!(
        message.contains("anything"),
        "must name the operation: {message}"
    );
}

/// 计划期拒绝面：注册表非空但名字未注册 → 42883 点名（不误报已注册名）。
#[tokio::test]
async fn unregistered_name_is_named_42883() {
    let db = Database::open_in_memory().await.unwrap();
    ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, v STRING)").await;
    db.register_operation("known", 2, write_two_args_handler("t"))
        .expect("register");
    let message = expect_sqlstate(
        db.execute_sql("CALL unknown(1)").await.unwrap_err(),
        "42883",
    );
    assert!(
        message.contains("unknown"),
        "must name the operation: {message}"
    );
    // 已注册名不受影响（对照）。
    match db.execute_sql("CALL known(1, 'x')").await {
        Ok(SqlOutcome::AffectedRows(count)) => assert_eq!(count, 1),
        other => panic!("registered op must run, got {other:?}"),
    }
}

/// 计划期拒绝面：arity 不符 → 42883 点名（含期望/实际数）。
#[tokio::test]
async fn arity_mismatch_is_named_42883() {
    let db = Database::open_in_memory().await.unwrap();
    ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, v STRING)").await;
    db.register_operation("add_row", 2, write_two_args_handler("t"))
        .expect("register");
    let message = expect_sqlstate(
        db.execute_sql("CALL add_row(1)").await.unwrap_err(),
        "42883",
    );
    assert!(
        message.contains("2") && message.contains("1"),
        "must carry expected and actual arity: {message}"
    );
}

/// 计划期拒绝面：实参形态白名单——列引用 / 子查询点名拒绝（0A000 能力名）。
#[tokio::test]
async fn non_literal_argument_forms_are_rejected_0a000() {
    let db = Database::open_in_memory().await.unwrap();
    ok(&db, "CREATE TABLE t (id INT PRIMARY KEY)").await;
    db.register_operation("op", 1, write_two_args_handler("t"))
        .expect("register");
    for sql in ["CALL op(id)", "CALL op((SELECT 1))"] {
        let message = expect_sqlstate(db.execute_sql(sql).await.unwrap_err(), "0A000");
        assert!(
            message.to_lowercase().contains("argument"),
            "must name the capability: {message}"
        );
    }
    // 拒绝零副作用：t 仍为空。
    assert_eq!(
        rows(&db, "SELECT id FROM t").await,
        Vec::<Vec<Value>>::new()
    );
}

/// 占位符实参全链：`CALL op(?, ?)` 经 `execute_with_params`——编号 → 槽位 →
/// 物化 → handler 收到参数值。
#[tokio::test]
async fn placeholder_arguments_flow_through_param_channel() {
    let db = Database::open_in_memory().await.unwrap();
    ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, v STRING)").await;
    db.register_operation("add_row", 2, write_two_args_handler("t"))
        .expect("register");
    match db
        .execute_with_params(
            "CALL add_row(?, ?)",
            &[Value::Int(3), Value::String("p".to_string())],
        )
        .await
    {
        Ok(SqlOutcome::AffectedRows(count)) => assert_eq!(count, 1),
        other => panic!("parameterized CALL must run, got {other:?}"),
    }
    assert_eq!(
        rows(&db, "SELECT id, v FROM t").await,
        vec![vec![Value::Int(3), Value::String("p".to_string())]]
    );
}

/// R1/S1.1、S1.2（ISS60）：负数字面量实参计划期折叠——sqlparser 不折叠前缀
/// 负号，`CALL op(-1)` / `CALL op(-1.5)` 须由 build_call 折叠后直传 handler
/// （`Value::Int(-1)` / `Value::Float(-1.5)`），语句成功落行。
#[tokio::test]
async fn negative_literal_arguments_fold_and_reach_handler() {
    let db = Database::open_in_memory().await.unwrap();
    ok(&db, "CREATE TABLE ti (v INT)").await;
    ok(&db, "CREATE TABLE tf (v FLOAT)").await;
    db.register_operation("neg_int", 1, write_one_arg_handler("ti"))
        .expect("register");
    db.register_operation("neg_float", 1, write_one_arg_handler("tf"))
        .expect("register");
    match db.execute_sql("CALL neg_int(-1)").await {
        Ok(SqlOutcome::AffectedRows(count)) => assert_eq!(count, 1, "one write_row = one row"),
        other => panic!("CALL neg_int(-1) must succeed, got {other:?}"),
    }
    assert_eq!(
        rows(&db, "SELECT v FROM ti").await,
        vec![vec![Value::Int(-1)]],
        "handler must receive Value::Int(-1)"
    );
    match db.execute_sql("CALL neg_float(-1.5)").await {
        Ok(SqlOutcome::AffectedRows(count)) => assert_eq!(count, 1, "one write_row = one row"),
        other => panic!("CALL neg_float(-1.5) must succeed, got {other:?}"),
    }
    assert_eq!(
        rows(&db, "SELECT v FROM tf").await,
        vec![vec![Value::Float(-1.5)]],
        "handler must receive Value::Float(-1.5)"
    );
}

/// R1/S1.3–S1.5：负号边界拒绝面——非数值操作数（`-'a'`）、占位符操作数
/// （`-?`，walker 编号后形态仍在计划拒绝臂；入口参数个数校验（MS31）先于
/// 计划期拒绝，故经参数通道按数供给）、一元加（`+1`）维持 0A000
/// `CALL ARGUMENT`（折叠白名单只收 Minus×数值字面量），拒绝零副作用。
#[tokio::test]
async fn negative_unary_boundary_forms_stay_rejected_0a000() {
    let db = Database::open_in_memory().await.unwrap();
    ok(&db, "CREATE TABLE t (id INT PRIMARY KEY)").await;
    db.register_operation("op", 1, write_two_args_handler("t"))
        .expect("register");
    for sql in ["CALL op(-'a')", "CALL op(+1)"] {
        let message = expect_sqlstate(db.execute_sql(sql).await.unwrap_err(), "0A000");
        assert!(
            message.to_lowercase().contains("argument"),
            "must name the capability: {message}"
        );
    }
    // `-?`：walker 已对 UnaryOp 内层占位符编号计数，入口按数供给参数后，
    // 形态拒绝仍在计划臂（0A000，参数不被消费）。
    let message = expect_sqlstate(
        db.execute_with_params("CALL op(-?)", &[Value::Int(1)])
            .await
            .unwrap_err(),
        "0A000",
    );
    assert!(
        message.to_lowercase().contains("argument"),
        "must name the capability: {message}"
    );
    // 拒绝零副作用：t 仍为空。
    assert_eq!(
        rows(&db, "SELECT id FROM t").await,
        Vec::<Vec<Value>>::new()
    );
}

/// R1/S1.7：折叠与占位符槽位并存——`CALL add_row(-1, ?)` 同句混用，编号
/// walker 计数不受折叠影响，handler 收到 `[Int(-1), Int(3)]`。
#[tokio::test]
async fn folded_negative_literal_coexists_with_placeholder_slot() {
    let db = Database::open_in_memory().await.unwrap();
    ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, v INT)").await;
    db.register_operation("add_row", 2, write_two_args_handler("t"))
        .expect("register");
    match db
        .execute_with_params("CALL add_row(-1, ?)", &[Value::Int(3)])
        .await
    {
        Ok(SqlOutcome::AffectedRows(count)) => assert_eq!(count, 1),
        other => panic!("parameterized CALL with folded literal must run, got {other:?}"),
    }
    assert_eq!(
        rows(&db, "SELECT id, v FROM t").await,
        vec![vec![Value::Int(-1), Value::Int(3)]]
    );
}

/// 操作内 UNIQUE 违反照常上抛（引擎既有门面文案）；违反语句整句回滚
///（零副作用拒绝语义不变）。
#[tokio::test]
async fn engine_gates_surface_unchanged_inside_operations() {
    let db = Database::open_in_memory().await.unwrap();
    ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, v INT UNIQUE)").await;
    db.register_operation("add_row", 2, write_two_args_handler("t"))
        .expect("register");
    match db.execute_sql("CALL add_row(1, 10)").await {
        Ok(SqlOutcome::AffectedRows(count)) => assert_eq!(count, 1),
        other => panic!("first CALL must run, got {other:?}"),
    }
    let err = db.execute_sql("CALL add_row(2, 10)").await.unwrap_err();
    assert!(
        err.message.contains("Duplicate"),
        "engine gate message must surface unchanged: {}",
        err.message
    );
    // 失败语句零副作用：成功行保持、失败行不存在。
    assert_eq!(
        rows(&db, "SELECT id, v FROM t ORDER BY id").await,
        vec![vec![Value::Int(1), Value::Int(10)]]
    );
}

/// MS63 Iteration 001（R6/S8c）：CALL handler 经 `write_row` 写违反行 →
/// `SqlError` 点名约束名 + SQLSTATE 23514、行未写入（与 SQL INSERT 同门）；
/// 写合法行成功落行。
#[tokio::test]
async fn call_write_row_check_violation_rejected_named() {
    let db = Database::open_in_memory().await.unwrap();
    ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, age INT CHECK (age > 0))").await;
    db.register_operation("add_row", 2, write_two_args_handler("t"))
        .expect("register");

    // 违反行：点名约束名、表名、违反值，SQLSTATE 23514。（CALL 实参白名单
    // 只收裸字面量——负号是一元运算形态，既有能力边界；违反值取 0。）
    let message = expect_sqlstate(
        db.execute_sql("CALL add_row(1, 0)").await.unwrap_err(),
        "23514",
    );
    assert!(
        message.contains("t_age_check") && message.contains("'t'") && message.contains("age = 0"),
        "must name constraint, table and value: {message}"
    );
    // 行未写入。
    assert_eq!(
        rows(&db, "SELECT id, age FROM t").await,
        Vec::<Vec<Value>>::new(),
        "violating row must be absent"
    );

    // 合法行照常落行。
    match db.execute_sql("CALL add_row(2, 8)").await {
        Ok(SqlOutcome::AffectedRows(count)) => assert_eq!(count, 1, "one write_row = one row"),
        other => panic!("legal CALL must succeed, got {other:?}"),
    }
    assert_eq!(
        rows(&db, "SELECT id, age FROM t ORDER BY id").await,
        vec![vec![Value::Int(2), Value::Int(8)]],
        "legal row must land"
    );
}

/// 操作体最小工具集读行：`read_rows` 按语句快照读（RR = 最新可见状态），
/// handler 读 → 写派生行全链成立。
#[tokio::test]
async fn operation_read_rows_sees_committed_state() {
    let db = Database::open_in_memory().await.unwrap();
    ok(&db, "CREATE TABLE t (id INT PRIMARY KEY)").await;
    ok(&db, "CREATE TABLE summary (n INT)").await;
    ok(&db, "INSERT INTO t VALUES (1)").await;
    ok(&db, "INSERT INTO t VALUES (2)").await;
    let handler: OperationHandler = Arc::new(|ctx: OperationContext, _args: Vec<Value>| {
        Box::pin(async move {
            let read = ctx.read_rows("t").await?;
            let n = read.len() as i64;
            ctx.write_row("summary", vec![Value::Int(n)]).await
        })
    });
    db.register_operation("count_rows", 0, handler)
        .expect("register");
    match db.execute_sql("CALL count_rows()").await {
        Ok(SqlOutcome::AffectedRows(count)) => assert_eq!(count, 1),
        other => panic!("CALL must run, got {other:?}"),
    }
    assert_eq!(
        rows(&db, "SELECT n FROM summary").await,
        vec![vec![Value::Int(2)]]
    );
}

/// async 让出与放弃回收（R9 单文件面）：CALL future 在 handler await 点被
/// 丢弃 → 守卫登记 → 下一条写语句前既有回收路径中止半途写。
///
/// MS69 T5：等待点用 handler 侧的 `Notify` 确定性控制点（不轮询 SELECT——
/// 默认 RR 语句视图按合同不读未提交写）。
#[tokio::test]
async fn abandoned_call_future_registers_guard_and_next_write_reclaims() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("abandon.db");
    {
        let db = Database::open(&path).await.unwrap();
        ok(&db, "CREATE TABLE t (id INT PRIMARY KEY, v STRING)").await;
        // handler：写一行（未提交）后通知测试并永久挂起——await 让出点。
        let written = Arc::new(Notify::new());
        let handler: OperationHandler = {
            let written = written.clone();
            Arc::new(move |ctx: OperationContext, args: Vec<Value>| {
                let written = written.clone();
                Box::pin(async move {
                    ctx.write_row("t", vec![args[0].clone(), args[1].clone()])
                        .await?;
                    written.notify_one();
                    std::future::pending::<()>().await;
                    Ok(())
                })
            })
        };
        db.register_operation("hang", 2, handler).expect("register");
        let caller = db.clone();
        let handle =
            tokio::spawn(async move { caller.execute_sql("CALL hang(1, 'abandoned')").await });
        // 等 handler 的写到达控制点（超时只作挂起保护，不作通过判据）。
        tokio::time::timeout(Duration::from_secs(5), written.notified())
            .await
            .expect("handler write control point must be reached");
        // await 点丢弃 → 守卫析构登记。
        handle.abort();
        let join_error = handle
            .await
            .expect_err("aborted CALL task must not complete successfully");
        assert!(
            join_error.is_cancelled(),
            "aborted CALL task must end cancelled, got {join_error:?}"
        );
        // 下一条写语句先回收（DML 臂 reclaim 先于 begin）→ 半途写中止。
        ok(&db, "INSERT INTO t VALUES (2, 'after')").await;
        assert_eq!(
            rows(&db, "SELECT id, v FROM t ORDER BY id").await,
            vec![vec![Value::Int(2), Value::String("after".to_string())]],
            "abandoned write must be reclaimed before the next write"
        );
        db.close().await.unwrap();
    }
    // 重开无半途写（磁盘见证）。
    let db = Database::open(&path).await.unwrap();
    assert_eq!(
        rows(&db, "SELECT id, v FROM t ORDER BY id").await,
        vec![vec![Value::Int(2), Value::String("after".to_string())]],
        "no half-written row may survive a reopen"
    );
    db.close().await.unwrap();
}

/// 只读会话 CALL 拒绝（`readonly_rejection` Call 臂，25006）：lib 调用方在
/// 只读打开的库上注册操作后 CALL——写形状在执行入口顶部点名。
#[tokio::test]
async fn readonly_session_call_is_rejected_25006() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ro.db");
    {
        let db = Database::open(&path).await.unwrap();
        ok(&db, "CREATE TABLE t (id INT)").await;
        db.close().await.unwrap();
    }
    let db = Database::open_readonly(&path).await.unwrap();
    let handler: OperationHandler =
        Arc::new(|_ctx: OperationContext, _args: Vec<Value>| Box::pin(async { Ok(()) }));
    db.register_operation("noop", 0, handler)
        .expect("registry is in-memory, writable face untouched");
    let err = db.execute_sql("CALL noop()").await.unwrap_err();
    assert_eq!(
        err.sqlstate.as_deref(),
        Some("25006"),
        "message: {}",
        err.message
    );
    assert!(err.message.contains("CALL"), "message: {}", err.message);
    db.close().await.unwrap();
}

/// S15（非 serve，CLI 形态）：CLI 无操作注册通道（A11）——CALL 恒 42883
/// 点名（JSON stderr 含 sqlstate 与操作名）。
#[test]
fn cli_call_without_registration_is_named_42883() {
    let dir = TempDir::new().unwrap();
    std::fs::create_dir_all(dir.path().join("db")).unwrap();
    let (code, _, _) = run_cli(dir.path(), &["new", "app"]);
    assert_eq!(code, Some(0), "new app failed");
    let (code, _stdout, stderr) = run_cli(dir.path(), &["app", "CALL add_row(1, 'x')"]);
    assert_ne!(code, Some(0), "CALL must be rejected without a registry");
    assert!(
        stderr.contains("42883") && stderr.contains("add_row"),
        "stderr must name sqlstate and operation: {stderr}"
    );
}
