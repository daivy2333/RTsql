//! 生命周期子命令实现 —— new / list / schema / dump / restore / import。
//!
//! 开库子命令复用 `execute_command_inner` 两阶段信号编排（open → work → close），
//! 锁冲突与格式拒绝由 open 链既有语义自然继承。

use super::render::{render, QueryPayload};
use super::resolve;
use super::{emit_stderr, emit_stdout, kind, sigint_future, sigterm_future, ExitStatus, FormatArg};
use crate::database::{BackupSummary, Database};
use crate::executor::Value;
use crate::parser::PlanError;
use crate::pipeline::{execute_stage, infer_ctas_column_types, parse_stage, plan_stage};
use crate::result::{value_to_json, SqlOutcome};
use crate::storage::catalog::{CatalogColumnRow, CatalogKind, CatalogRow};
use crate::storage::integrity::{check_integrity, FindingSeverity, IntegrityReport};
use crate::storage::page_format::ColumnType;
use std::path::Path;
use std::time::Duration;

/// `new <name|path>`：已存在拒绝 → 建父目录 → open 建库 + close checkpoint → 静默。
pub(super) async fn new_db(
    target: &str,
    key: Option<&str>,
    lock_wait: Option<Duration>,
) -> ExitStatus {
    let db_path = match resolve::resolve_db_path(target) {
        Ok(path) => path,
        Err(e) => return ExitStatus::General(e),
    };
    if db_path.exists() {
        return ExitStatus::General(format!("{} already exists", db_path.display()));
    }
    if let Some(parent) = db_path.parent() {
        if !parent.as_os_str().is_empty() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                return ExitStatus::General(format!(
                    "failed to create directory {}: {}",
                    parent.display(),
                    e
                ));
            }
        }
    }
    // work 为空闭包：open 建库（0 字节写头 + catalog bootstrap）+ close 落盘即全部工作
    super::execute_command_inner(
        &db_path,
        key,
        lock_wait,
        move |_db| Box::pin(async { ExitStatus::Success }),
        sigint_future,
        sigterm_future,
    )
    .await
}

/// `list`：枚举集中区 `*.db` 常规文件（名称、大小），按名称排序渲染为行集；不开库。
pub(super) async fn list(format: Option<FormatArg>) -> ExitStatus {
    let dir = match resolve::db_dir() {
        Ok(dir) => dir,
        Err(e) => return ExitStatus::General(e),
    };

    let mut files: Vec<(String, u64)> = Vec::new();
    match std::fs::read_dir(&dir) {
        Ok(entries) => {
            for entry in entries.flatten() {
                let Ok(file_type) = entry.file_type() else {
                    continue;
                };
                if !file_type.is_file() {
                    continue;
                }
                let path = entry.path();
                if path.extension().is_none_or(|ext| ext != "db") {
                    continue;
                }
                let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                files.push((name, size));
            }
        }
        // 目录不存在：空行集（与空目录同语义）
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return ExitStatus::General(format!(
                "failed to read directory {}: {}",
                dir.display(),
                e
            ))
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let rows = files
        .into_iter()
        .map(|(name, size)| vec![serde_json::Value::from(name), serde_json::Value::from(size)])
        .collect();
    let text = render(
        kind(format),
        &["name".to_string(), "size_bytes".to_string()],
        &QueryPayload::Rows(rows),
    );
    match emit_stdout(&text) {
        Ok(()) => ExitStatus::Success,
        Err(e) => ExitStatus::General(e),
    }
}

/// `delete <db>`：文件级删除主文件与 `.wal` / `.checkpoint` 伴生文件族。
/// 缓存文件存在时，在主文件那一行之后按同一句式报告；实删还把它删掉。
/// 缓存不存在、名字过长、基目录解析失败或规范路径取不到时不加行。
///
/// 不开库、不校验库内容（头部无效或零字节同样可删）、不调用 `resolve_password`。
/// 锁探测与删除在同一个 `try_lock` 持有窗口内完成，消除检查-删除竞态：持有
/// 引擎同款 advisory 独占锁期间不可能存在其他 RTsql 打开者。`dry_run` 是纯
/// 预览——不探测锁、不打开文件，因此对打开中的库 dry-run 成功而实删失败是预期差异。
pub(super) fn delete_db(db: &str, dry_run: bool) -> ExitStatus {
    let db_path = match resolve_existing_db(db) {
        Ok(path) => path,
        Err(status) => return status,
    };
    if dry_run {
        return delete_file_family(&db_path, true);
    }
    // 锁对象即主库文件本身（与 FileStorage::open_with_key 同原语、同语义）
    let lock = match std::fs::File::open(&db_path) {
        Ok(file) => file,
        Err(e) => {
            return ExitStatus::General(format!("failed to open {}: {}", db_path.display(), e))
        }
    };
    match lock.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => {
            return ExitStatus::Locked(format!("database is locked: {}", db_path.display()))
        }
        Err(std::fs::TryLockError::Error(e)) => {
            return ExitStatus::General(format!("failed to lock {}: {}", db_path.display(), e))
        }
    }
    let status = delete_file_family(&db_path, false);
    drop(lock);
    status
}

/// 逐文件报告并删除文件族（`dry_run` 时只报告）：伴生 `.wal` / `.checkpoint`
/// 优先、主文件最后——中途崩溃的最坏残留态是「主文件在而伴生已清」，主文件
/// 按最后 checkpoint 状态干净可开、可重试；反序会在新库重建后残留可被恢复
/// 重放的旧 WAL。缺失伴生文件报 `absent` 不算错误；首个非 NotFound 错误在报告后
/// 整体 General。缓存路径在主文件还在时取好。实删只在主文件已经不在、且缓存
/// 文件存在时删除缓存；缓存不存在不加行。
fn delete_file_family(db_path: &Path, dry_run: bool) -> ExitStatus {
    #[cfg(feature = "crypto")]
    let cache_path = super::key_cache::cache_path_for_delete(db_path);
    #[cfg(not(feature = "crypto"))]
    let cache_path: Option<std::path::PathBuf> = None;

    let mut lines: Vec<String> = Vec::new();
    let mut failure: Option<String> = None;

    for path in [
        db_path.with_extension("wal"),
        db_path.with_extension("checkpoint"),
        db_path.to_path_buf(),
    ] {
        let shown = path.display().to_string();
        let size = match std::fs::metadata(&path) {
            Ok(meta) => Some(meta.len()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                let message = format!("failed to stat {shown}: {e}");
                lines.push(message.clone());
                failure.get_or_insert(message);
                continue;
            }
        };
        if dry_run {
            lines.push(match size {
                Some(n) => format!("would delete {shown} ({n} bytes)"),
                None => format!("absent {shown}"),
            });
            continue;
        }
        match size {
            None => lines.push(format!("absent {shown}")),
            Some(n) => match std::fs::remove_file(&path) {
                Ok(()) => lines.push(format!("deleted {shown} ({n} bytes)")),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    lines.push(format!("absent {shown}"))
                }
                Err(e) => {
                    let message = format!("failed to delete {shown}: {e}");
                    lines.push(message.clone());
                    failure.get_or_insert(message);
                }
            },
        }
    }

    if let Some(path) = cache_path.as_deref() {
        if dry_run || !db_path.exists() {
            report_existing_cache(&mut lines, &mut failure, path, dry_run);
        }
    }

    if let Err(e) = emit_stdout(&lines.join("\n")) {
        return ExitStatus::General(e);
    }
    match failure {
        Some(message) => ExitStatus::General(message),
        None => ExitStatus::Success,
    }
}

/// 缓存文件存在才加一行。句子与家族相同，但不写 `absent`。
fn report_existing_cache(
    lines: &mut Vec<String>,
    failure: &mut Option<String>,
    path: &std::path::Path,
    dry_run: bool,
) {
    let shown = path.display().to_string();
    let size = match std::fs::metadata(path) {
        Ok(meta) => meta.len(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        Err(e) => {
            let message = format!("failed to stat {shown}: {e}");
            lines.push(message.clone());
            failure.get_or_insert(message);
            return;
        }
    };
    if dry_run {
        lines.push(format!("would delete {shown} ({size} bytes)"));
        return;
    }
    match std::fs::remove_file(path) {
        Ok(()) => lines.push(format!("deleted {shown} ({size} bytes)")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            let message = format!("failed to delete {shown}: {e}");
            lines.push(message.clone());
            failure.get_or_insert(message);
        }
    }
}

/// `checkpoint <db>`：显式落盘——WAL 截断 + checkpoint 位点推进，已提交数据
/// 落稳且外部备份/接管文件前有一个干净同步点（I079）。零工作（无 WAL 追加
/// 且无脏页）时 stdout 明示早退，`Database::checkpoint()` 的 MS18 零工作跳过
/// 语义不变。锁冲突经 `--busy-timeout`/env 等待预算后维持 `DatabaseLocked`
/// exit 4（`open_error_status` 既有承载）；`--readonly`/`:memory:` 组合由
/// 全局守卫前置 exit 2，不可达本函数。
pub(super) async fn checkpoint_db(
    db: &str,
    key: Option<&str>,
    lock_wait: Option<Duration>,
) -> ExitStatus {
    let db_path = match resolve_existing_db(db) {
        Ok(p) => p,
        Err(status) => return status,
    };
    super::execute_command_inner(
        &db_path,
        key,
        lock_wait,
        move |db| {
            Box::pin(async move {
                // 零工作谓词必须在 checkpoint() 之前取样（checkpoint 清脏页）。
                // 会话持独占锁期间无并发写者，取样稳定。新会话 get_write_count
                // 恒 0，判定由 has_dirty_pages 承载。wal_writer 为 None 的臂在
                // 本命令路径不可达（只读/内存组合已被守卫拦截），防御性按
                // 「有工作」处理即可，不加专门拒绝。
                // T2（change 2026-10-04-external-review-gaps D2）：打开时 WAL
                // 曾含事务记录的恢复会话（含零 redo 形态——恢复重放零页写入，
                // 取样谓词为真）视同未决工作，消息 SHALL 报告实际执行而非
                // "no pending work"。
                let zero_work = match &db.wal_writer {
                    Some(wal) => {
                        wal.get_write_count() == 0
                            && !db.buffer_pool.has_dirty_pages()
                            && !db.wal_pending_at_open()
                    }
                    None => true,
                };
                if let Err(e) = db.checkpoint().await {
                    return ExitStatus::General(format!("checkpoint failed: {e}"));
                }
                let line = if zero_work {
                    "checkpoint complete (no pending work; wal untouched)"
                } else {
                    "checkpoint complete (wal truncated; checkpoint site advanced)"
                };
                match emit_stdout(line) {
                    Ok(()) => ExitStatus::Success,
                    Err(e) => ExitStatus::General(e),
                }
            })
        },
        sigint_future,
        sigterm_future,
    )
    .await
}

/// `check <db>`：只读结构完整性扫描——页 census + catalog/数据链/溢出链/
/// 索引树遍历，损坏逐行报告（页位置 + 损坏语义），干净库 stdout 恰一行确认。
/// 全程 readonly 打开（共享锁 + 锁等待预算）；WAL 未决经既有开库拒绝面
/// exit 1——不为校验改用读写打开触发恢复写。退出码：干净 0、error 级
/// finding 1（info 级不改退出码）、锁 4、钥 5；`--readonly`/`:memory:` 组合
/// 由全局守卫前置 exit 2，不可达本函数。
pub(super) async fn check_db(
    db: &str,
    key: Option<&str>,
    lock_wait: Option<Duration>,
) -> ExitStatus {
    let db_path = match resolve_existing_db(db) {
        Ok(p) => p,
        Err(status) => return status,
    };
    super::execute_command_inner_mode(
        &db_path,
        key,
        true,
        false,
        lock_wait,
        move |db, _attach_session| {
            Box::pin(async move {
                let report = match check_integrity(&db.buffer_pool, &db.table_manager).await {
                    Ok(report) => report,
                    Err(e) => return ExitStatus::General(format!("check failed: {e}")),
                };
                let mut lines = integrity_finding_lines(&report);
                // 干净库恰一行确认；有 finding 时末行为汇总计数。
                lines.push(if report.findings.is_empty() {
                    format!(
                        "check ok: {} pages scanned, no corruption found",
                        report.total_pages
                    )
                } else {
                    format!(
                        "check: {} pages scanned, {} error(s), {} info",
                        report.total_pages,
                        report.error_count(),
                        report.info_count()
                    )
                });
                if let Err(e) = emit_stdout(&lines.join("\n")) {
                    return ExitStatus::General(e);
                }
                if report.error_count() > 0 {
                    ExitStatus::General(format!(
                        "check found {} error finding(s)",
                        report.error_count()
                    ))
                } else {
                    ExitStatus::Success
                }
            })
        },
        sigint_future,
        sigterm_future,
    )
    .await
}

/// MS62 T6：integrity findings 的逐行渲染单源——`check_db` 与 `backup_db`
/// 验证段共用，文案逐字节一致（tag: page N: 消息）。
fn integrity_finding_lines(report: &IntegrityReport) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for finding in &report.findings {
        let tag = match finding.severity {
            FindingSeverity::Error => "error",
            FindingSeverity::Info => "info",
        };
        match finding.page {
            Some(page) => lines.push(format!("{tag}: page {page}: {}", finding.message)),
            None => lines.push(format!("{tag}: {}", finding.message)),
        }
    }
    lines
}

/// MS62 T6：`backup <db> <dest>`：停写窗口内产出单一 `.db` 完整副本并默认
/// 自带验证。阶段 1 读写打开源库（advisory 独占锁 + lock_wait；占用经既有
/// `DatabaseLocked` 面 exit 4，S8），work 闭包内 `db.backup_to(dest_resolved)`
/// （dest 裸名沿 `resolve_db_path`，含 `/` 直开；已存在由 `backup_to` 点名
/// 拒绝 exit 1，S10）；阶段 2 对副本只读打开（走 000 打开检测面——外来/
/// 残缺伴生点名拒绝，S12）执行 `check_integrity` + 逐表行数比对，任一不
/// 成立 → General 1 点名差异（差异表名与两侧行数 / integrity error 行）；
/// 成功输出一行汇总（表数/总行数/完整性确认）。副本验证失败时源库与副本
/// 文件均不再改动（副本残留磁盘，重跑因目标存在拒绝，S3 同面）。退出码
/// 矩阵不新增类别：占用 4、验证失败 1、钥 5；钥沿既有
/// `--key`/`--password-file`/`RTSQL_KEY` 通道穿线，副本验证同钥（S7）。
pub(super) async fn backup_db(
    db: &str,
    dest: &str,
    key: Option<&str>,
    lock_wait: Option<Duration>,
) -> ExitStatus {
    let db_path = match resolve_existing_db(db) {
        Ok(p) => p,
        Err(status) => return status,
    };
    let dest_path = match resolve::resolve_db_path(dest) {
        Ok(p) => p,
        Err(e) => return ExitStatus::General(e),
    };
    // 阶段 1：备份（读写打开源库）。摘要经槽位带出——work 闭包的返回面是
    // ExitStatus，验证段需要窗口内逐表行数；`execute_command_inner` await
    // 到 work 结束，槽位此时已定。
    let summary_slot: std::sync::Arc<
        std::sync::Mutex<Option<std::result::Result<BackupSummary, String>>>,
    > = std::sync::Arc::new(std::sync::Mutex::new(None));
    let slot_for_work = summary_slot.clone();
    let work_dest = dest_path.clone();
    let status = super::execute_command_inner(
        &db_path,
        key,
        lock_wait,
        move |db| {
            let slot = slot_for_work.clone();
            Box::pin(async move {
                match db.backup_to(&work_dest).await {
                    Ok(summary) => {
                        *slot.lock().unwrap() = Some(Ok(summary));
                        ExitStatus::Success
                    }
                    Err(e) => {
                        *slot.lock().unwrap() = Some(Err(e.to_string()));
                        ExitStatus::General(format!("backup failed: {e}"))
                    }
                }
            })
        },
        sigint_future,
        sigterm_future,
    )
    .await;
    if !matches!(status, ExitStatus::Success) {
        return status;
    }
    let summary = match summary_slot.lock().unwrap().take() {
        Some(Ok(summary)) => summary,
        _ => {
            return ExitStatus::General(
                "backup failed: no summary recorded (internal dispatch error)".to_string(),
            )
        }
    };

    // 阶段 2：验证——副本只读打开（走 000 打开检测面），开库失败经
    // `open_error_status` 既有映射（锁 4 / 钥 5 / 外来伴生与残缺点名 1）。
    super::execute_command_inner_mode(
        &dest_path,
        key,
        true,
        false,
        lock_wait,
        move |copy, _attach_session| {
            Box::pin(async move { verify_backup_copy(copy, &summary).await })
        },
        sigint_future,
        sigterm_future,
    )
    .await
}

/// 验证段：`check_integrity` 无 error 级 finding + 副本表集合与备份取样
/// 集合一致 + 逐表 `SELECT COUNT(*)` 比对。成功输出一行汇总（表数/总行数/
/// 完整性确认）；失败 General 1 并点名差异。
async fn verify_backup_copy(copy: &Database, summary: &BackupSummary) -> ExitStatus {
    let report = match check_integrity(&copy.buffer_pool, &copy.table_manager).await {
        Ok(report) => report,
        Err(e) => {
            return ExitStatus::General(format!(
                "backup verification failed: integrity scan error: {e}"
            ))
        }
    };
    if report.error_count() > 0 {
        let mut lines = integrity_finding_lines(&report);
        lines.push(format!(
            "backup verification failed: {} integrity error finding(s)",
            report.error_count()
        ));
        if let Err(e) = emit_stdout(&lines.join("\n")) {
            return ExitStatus::General(e);
        }
        return ExitStatus::General(format!(
            "backup verification failed: {} integrity error finding(s)",
            report.error_count()
        ));
    }
    // 表集合一致：副本多出的表点名（备份窗口后新表不可能进入字节副本，
    // 出现即副本谱系异常）。
    let copy_tables = match copy.table_manager.catalog().scan_tables().await {
        Ok(rows) => rows,
        Err(e) => {
            return ExitStatus::General(format!(
                "backup verification failed: catalog scan error: {e}"
            ))
        }
    };
    for row in &copy_tables {
        if row.kind == CatalogKind::Table && !summary.table_rows.contains_key(&row.table_name) {
            return ExitStatus::General(format!(
                "backup verification failed: table '{}' exists in the copy but not in the backup summary",
                row.table_name
            ));
        }
    }
    // 逐表行数比对（差异表名与两侧行数点名）。
    for (table, expected) in &summary.table_rows {
        let actual = match copy_row_count(copy, table).await {
            Ok(count) => count,
            Err(e) => {
                return ExitStatus::General(format!(
                    "backup verification failed: table '{table}' count error: {e}"
                ))
            }
        };
        if actual != *expected {
            return ExitStatus::General(format!(
                "backup verification failed: table '{table}' row count mismatch: backup {expected}, copy {actual}"
            ));
        }
    }
    let line = format!(
        "backup ok: {} tables, {} rows, integrity verified",
        summary.table_rows.len(),
        summary.total_rows()
    );
    match emit_stdout(&line) {
        Ok(()) => ExitStatus::Success,
        Err(e) => ExitStatus::General(e),
    }
}

/// 副本单表行数——既有执行通道的 `SELECT COUNT(*)`（只读会话读语句不取
/// 任何闸门）。
async fn copy_row_count(copy: &Database, table: &str) -> std::result::Result<u64, String> {
    match copy
        .execute_sql(&format!("SELECT COUNT(*) FROM \"{table}\""))
        .await
    {
        Ok(SqlOutcome::Rows { rows, .. }) => match rows.first().and_then(|row| row.first()) {
            Some(Value::Int(n)) if *n >= 0 => Ok(*n as u64),
            Some(Value::Int(n)) => Err(format!("COUNT(*) returned {n}")),
            _ => Err("COUNT(*) returned no integer cell".to_string()),
        },
        Ok(other) => Err(format!("expected rows, got {other:?}")),
        Err(e) => Err(e.message),
    }
}

/// `schema <db>`：逐用户表输出一行 CREATE TABLE DDL；空库无输出、静默 exit 0。
pub(super) async fn schema(db: &str, key: Option<&str>, lock_wait: Option<Duration>) -> ExitStatus {
    let db_path = match resolve::resolve_db_path(db) {
        Ok(path) => path,
        Err(e) => return ExitStatus::General(e),
    };
    if !db_path.exists() {
        return ExitStatus::General(format!("{} does not exist", db_path.display()));
    }
    super::execute_command_inner(
        &db_path,
        key,
        lock_wait,
        move |db| {
            Box::pin(async move {
                // 系统表不可经 SQL 查询，DDL 数据只能走内部 catalog 读 API
                let catalog = db.table_manager.catalog();
                let tables = match catalog.scan_tables().await {
                    Ok(tables) => tables,
                    Err(e) => return ExitStatus::General(format!("failed to scan catalog: {}", e)),
                };
                // MS21 Iter005 (T5-a/D12)：视图行不进 schema 输出（D15）。
                for table in tables.into_iter().filter(|t| t.kind == CatalogKind::Table) {
                    let mut columns = match catalog.scan_columns(&table.table_name).await {
                        Ok(columns) => columns,
                        Err(e) => {
                            return ExitStatus::General(format!("failed to scan catalog: {}", e))
                        }
                    };
                    columns.sort_by_key(|col| col.column_index);
                    let ddl = create_table_sql(&table, &columns);
                    if let Err(e) = emit_stdout(&ddl) {
                        return ExitStatus::General(e);
                    }
                }
                ExitStatus::Success
            })
        },
        sigint_future,
        sigterm_future,
    )
    .await
}

/// `dump <db>`：逐用户表输出 DDL 行 + 全行 INSERT 语句流（SQL 文本导出）；
/// 空库无输出、静默 exit 0。catalog 表序即输出序。
pub(super) async fn dump(db: &str, key: Option<&str>, lock_wait: Option<Duration>) -> ExitStatus {
    let db_path = match resolve::resolve_db_path(db) {
        Ok(path) => path,
        Err(e) => return ExitStatus::General(e),
    };
    if !db_path.exists() {
        return ExitStatus::General(format!("{} does not exist", db_path.display()));
    }
    super::execute_command_inner(
        &db_path,
        key,
        lock_wait,
        move |db| {
            Box::pin(async move {
                let catalog = db.table_manager.catalog();
                let tables = match catalog.scan_tables().await {
                    Ok(tables) => tables,
                    Err(e) => return ExitStatus::General(format!("failed to scan catalog: {}", e)),
                };
                // MS21 Iter005 (T5-a/D12)：视图行不进 dump（D15：dump 文本
                // 仍为 CREATE TABLE + INSERT，视图不跨 dump 存续）。
                for table in tables.into_iter().filter(|t| t.kind == CatalogKind::Table) {
                    // Iter 002 T9（change 2026-09-30-catalog-durability-and-cli-surface）：
                    // 导出前数据页链完整性预检（纵深防御——Iteration 000 已根因
                    // 修复 catalog 持久化，此处覆盖存量损坏形态）。断链不阻断
                    // 导出：stderr 一行告警，继续导出可达部分，退出码保持 0。
                    let chain =
                        match db.table_manager.data_chain_status(&table.table_name).await {
                            Ok(chain) => chain,
                            Err(e) => {
                                return ExitStatus::General(format!(
                                    "failed to inspect table {}: {}",
                                    table.table_name, e
                                ))
                            }
                        };
                    if !chain.is_complete() {
                        let warning = match chain.terminal {
                            Some(terminal) => format!(
                                "warning: table '{}' data page chain is incomplete (catalog tail page {}, chain ends at page {}); backup may be incomplete, database may be damaged",
                                table.table_name, chain.tail.0, terminal.0
                            ),
                            None => format!(
                                "warning: table '{}' data page chain does not terminate (catalog tail page {}); backup may be incomplete, database may be damaged",
                                table.table_name, chain.tail.0
                            ),
                        };
                        emit_stderr(&warning);
                    }
                    let mut columns = match catalog.scan_columns(&table.table_name).await {
                        Ok(columns) => columns,
                        Err(e) => {
                            return ExitStatus::General(format!("failed to scan catalog: {}", e))
                        }
                    };
                    columns.sort_by_key(|col| col.column_index);
                    if let Err(e) = emit_stdout(&create_table_sql(&table, &columns)) {
                        return ExitStatus::General(e);
                    }
                    let rows = match select_all_rows(db, &table.table_name).await {
                        Ok(rows) => rows,
                        Err(status) => return status,
                    };
                    for row in rows {
                        // MS13 T5: 日期族列输出类型化字面量（值已经 value_to_json
                        // 渲染为 DA5 字符串）；其余列走既有 sql_literal。行序 =
                        // SELECT * 恒等投影 = catalog 列序（column_index 升序）。
                        let values: Vec<String> = row
                            .iter()
                            .zip(columns.iter())
                            .map(|(v, col)| match col.column_type {
                                ColumnType::Date | ColumnType::Timestamp => {
                                    typed_datetime_literal(v, &col.column_type)
                                }
                                ColumnType::Blob => blob_sql_literal(v),
                                _ => sql_literal(v),
                            })
                            .collect();
                        let insert = format!(
                            "INSERT INTO {} VALUES ({});",
                            quote_ident(&table.table_name),
                            values.join(", ")
                        );
                        if let Err(e) = emit_stdout(&insert) {
                            return ExitStatus::General(e);
                        }
                    }
                }
                ExitStatus::Success
            })
        },
        sigint_future,
        sigterm_future,
    )
    .await
}

/// `SELECT * FROM <t>` 经 pipeline 三 stage 取行集。表名经 quote_ident
/// 转义后写入扫描 SQL（与 dump CREATE/INSERT 输出面同一转义 helper）：
/// 解析归一化后裸名与带引号拼写汇聚同一 catalog 名，quote_ident 对裸名
/// 无害（"items" 解析回 items），对 catalog 名含引号字符的表（历史带引号
/// 表名的 restore 产物）必需——裸插值会被解析为去引号名而查表失败。
/// SELECT * 恒等投影保证行形状 = schema 列序（MS10-T01 R6，projection_test
/// 锁定）。
async fn select_all_rows(
    db: &Database,
    table: &str,
) -> Result<Vec<Vec<serde_json::Value>>, ExitStatus> {
    let sql = format!("SELECT * FROM {}", quote_ident(table));
    let statements = match parse_stage(&sql).await {
        Ok(statements) => statements,
        Err(e) => {
            return Err(ExitStatus::General(format!(
                "failed to dump table {}: {}",
                table, e
            )))
        }
    };
    let Some(stmt) = statements.first() else {
        return Err(ExitStatus::General(format!(
            "failed to dump table {}: empty statement list",
            table
        )));
    };
    let stmt_text = stmt.to_string();
    let plan = match plan_stage(db, &stmt_text, stmt).await {
        Ok(plan) => plan,
        Err(e) => {
            return Err(ExitStatus::General(format!(
                "failed to dump table {}: {}",
                table, e
            )))
        }
    };
    match execute_stage(db, plan).await {
        // MS31-T01：查询结果携原生 `Value` 行——dump 的 SQL 字面量面消费 JSON
        // 值，边界转换用与既有执行链同源的 `value_to_json`（逐字节一致）。
        Ok(SqlOutcome::Rows { rows, .. }) => Ok(rows
            .into_iter()
            .map(|row| row.into_iter().map(value_to_json).collect())
            .collect()),
        Err(error) => Err(ExitStatus::General(format!(
            "failed to dump table {}: {}",
            table, error.message
        ))),
        Ok(other) => Err(ExitStatus::General(format!(
            "unexpected response while dumping table {}: {:?}",
            table, other
        ))),
    }
}

/// 引擎 JSON 值 → SQL 字面量（dump 生成 INSERT 用）。与 planner 字面量解析
/// 往返：Number 先 i64 后 f64（f64 Display 为最短往返表示）；Bool→TRUE/FALSE；
/// String 单引号加倍；Null→NULL。引擎值只产生以上形状（value_to_json 已把
/// 非有限 Float 转 Null），其余 JSON 形状不可达，防御性归为 NULL。
fn sql_literal(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::Null => "NULL".to_string(),
        serde_json::Value::Bool(b) => {
            if *b {
                "TRUE".to_string()
            } else {
                "FALSE".to_string()
            }
        }
        serde_json::Value::Number(n) => match n.as_i64() {
            Some(i) => i.to_string(),
            None => n.to_string(),
        },
        serde_json::Value::String(s) => format!("'{}'", s.replace('\'', "''")),
        serde_json::Value::Array(_) | serde_json::Value::Object(_) => "NULL".to_string(),
    }
}

/// MS13 T5：日期族列的类型化字面量（dump 往返 plan 期解析通路）。值已经是
/// DA5 字符串（value_to_json 日期族渲染），包裹 `DATE '...'`/`TIMESTAMP '...'`
/// 后与 `build_insert` 的 TypedString 臂往返；Null 值仍输出 NULL。
fn typed_datetime_literal(v: &serde_json::Value, col_type: &ColumnType) -> String {
    match v {
        serde_json::Value::String(s) => {
            let prefix = match col_type {
                ColumnType::Timestamp => "TIMESTAMP",
                _ => "DATE",
            };
            format!("{} '{}'", prefix, s.replace('\'', "''"))
        }
        _ => sql_literal(v),
    }
}

/// `restore <db> <file|->`：目标须为空库；读 dump SQL 文本逐条静默执行
/// （每条独立 auto-commit，逐条生效），成功静默 exit 0。执行期任一语句失败
/// 立即停止：exit 3 序号定位，失败前语句已生效。
pub(super) async fn restore(
    db: &str,
    file: &str,
    key: Option<&str>,
    lock_wait: Option<Duration>,
) -> ExitStatus {
    let db_path = match resolve::resolve_db_path(db) {
        Ok(path) => path,
        Err(e) => return ExitStatus::General(e),
    };
    if !db_path.exists() {
        return ExitStatus::General(format!("{} does not exist", db_path.display()));
    }
    let file = file.to_string();
    // 闭包内错误文案用副本；原 db_path 供编排借用
    let db_path_in_work = db_path.clone();
    super::execute_command_inner(
        &db_path,
        key,
        lock_wait,
        move |db| {
            Box::pin(async move {
                // 空库前置（D8）：先空库检查后读文件（避免对拒绝目标白读大文件）
                let catalog = db.table_manager.catalog();
                match catalog.scan_tables().await {
                    // MS21 Iter005 (T5-a/D12)：视图行不构成非空拒绝（D15：
                    // restore 通道不消费视图）。
                    Ok(tables) if tables.iter().any(|t| t.kind == CatalogKind::Table) => {
                        return ExitStatus::General(format!(
                            "{} is not empty; restore requires an empty database",
                            db_path_in_work.display()
                        ));
                    }
                    Ok(_) => {}
                    Err(e) => return ExitStatus::General(format!("failed to scan catalog: {}", e)),
                }
                let sql_text = match read_restore_input(&file) {
                    Ok(text) => text,
                    Err(e) => return ExitStatus::General(e),
                };
                let statements = match parse_stage(&sql_text).await {
                    Ok(statements) => statements,
                    // parse 全串解析、零执行（与主命令同语义）：单层
                    // `Parse error:` 前缀 + 行列定位，无 SQLSTATE 分类（ISS11）。
                    Err(e) => return ExitStatus::Sql(format!("Parse error: {e}"), None),
                };
                let total = statements.len();
                for (index, stmt) in statements.iter().enumerate() {
                    let statement_text = stmt.to_string();
                    let plan = match plan_stage(db, &statement_text, stmt).await {
                        Ok(plan) => plan,
                        Err(e) => {
                            return super::sql_failure_status(
                                index + 1,
                                total,
                                &e.to_string(),
                                &statement_text,
                                false,
                                None,
                            )
                        }
                    };
                    // restore 不渲染：dump 文本面只有 CREATE/INSERT，
                    // 其余结果静默忽略
                    if let Err(error) = execute_stage(db, plan).await {
                        return super::sql_failure_status(
                            index + 1,
                            total,
                            &error.message,
                            &statement_text,
                            false,
                            None,
                        );
                    }
                }
                ExitStatus::Success
            })
        },
        sigint_future,
        sigterm_future,
    )
    .await
}

/// restore 输入读取：`-` 读 stdin，其余按文件路径读。
fn read_restore_input(file: &str) -> Result<String, String> {
    if file == "-" {
        std::io::read_to_string(std::io::stdin())
            .map_err(|e| format!("failed to read stdin: {}", e))
    } else {
        std::fs::read_to_string(file).map_err(|e| format!("failed to read {}: {}", file, e))
    }
}

/// `import <db> <table> <file|-> --csv`：CSV 导入。首行表头按列名与表列
/// 匹配（顺序无关），逐行按 schema 重排 + 类型转换，逐条 INSERT
/// （auto-commit）；成功输出受影响行数。
///
/// MS29 T1/T2/T3：`file` 接受 `-`（stdin，对齐 restore 先例）；目标表
/// 不存在时按 CSV 表头自动建表（类型推导复用 `infer_ctas_column_types`
/// 矩阵、无主键）；`:memory:` 组合豁免生命周期子命令的内存库拒绝
/// （内存库打开，进程退出即弃）。
// MS29 Cycle 001-replan 自检修复：T1/T2/T3 通道参数（stdin 豁免 + 自动建表
// + memory 路由）使形参数超出 clippy 默认阈值；参数均为分派臂直达语义，
// 收拢成结构体反而加间接层，按通道先例显式豁免。
#[allow(clippy::too_many_arguments)]
pub(super) async fn import_csv(
    db: &str,
    table: &str,
    file: &str,
    csv_flag: bool,
    format: Option<FormatArg>,
    key: Option<&str>,
    lock_wait: Option<Duration>,
    memory: bool,
) -> ExitStatus {
    // 当前唯一支持格式必须显式声明；先于一切 IO
    if !csv_flag {
        return ExitStatus::Usage(
            "rtsql import requires --csv (the only supported import format)".to_string(),
        );
    }
    // MS29 T3：`:memory:` 不解析为文件路径、不校验存在性（内存库无文件；
    // db_path 只用于错误文案）。
    let db_path = if memory {
        Path::new(db).to_path_buf()
    } else {
        let db_path = match resolve::resolve_db_path(db) {
            Ok(path) => path,
            Err(e) => return ExitStatus::General(e),
        };
        if !db_path.exists() {
            return ExitStatus::General(format!("{} does not exist", db_path.display()));
        }
        db_path
    };
    let table = table.to_string();
    let file = file.to_string();
    super::execute_command_inner_mode(
        &db_path,
        key,
        false,
        memory,
        lock_wait,
        move |db, _attach_session| {
            Box::pin(async move {
                // MS29 T2：目标表缺失不再是拒绝——进入自动建表路径；既有表
                // 路径逐字节保持。
                let meta = db.get_table(&table).await.ok();
                // MS29 T1（D1）：`-` 读 stdin，其余按文件路径打开；两分支统一
                // 为 trait 对象 reader（stdin 读错误随 headers/records 读取面
                // 自然产生）。
                let mut reader: csv::Reader<Box<dyn std::io::Read + Send>> = if file == "-" {
                    csv::Reader::from_reader(Box::new(std::io::stdin()))
                } else {
                    match csv::Reader::from_path(&file) {
                        Ok(reader) => csv::Reader::from_reader(Box::new(reader.into_inner())),
                        Err(e) => {
                            return ExitStatus::General(format!("failed to read {}: {}", file, e))
                        }
                    }
                };
                let headers = match reader.headers() {
                    Ok(headers) => headers.clone(),
                    Err(e) => {
                        return ExitStatus::General(format!(
                            "failed to read CSV header from {}: {}",
                            file, e
                        ))
                    }
                };

                // MS29 T2：schema 来源分叉——既有表按列名匹配；表缺失时按
                // 表头推导类型并经常规建表通道建表（守卫自然生效）。两臂收敛
                // 为同一 schema/col_index/records 组合，插入循环零分叉。
                let (schema, col_index, records) = if let Some(meta) = meta {
                    let schema = meta.columns.clone();

                    // 表头匹配：表全部列必须在表头中（缺失 → General 含列名）
                    let mut col_index: Vec<usize> = Vec::with_capacity(schema.len());
                    for (name, _) in &schema {
                        match headers.iter().position(|h| h == name) {
                            Some(index) => col_index.push(index),
                            None => {
                                return ExitStatus::General(format!(
                                    "CSV header is missing column \"{}\" of table {}",
                                    name, table
                                ))
                            }
                        }
                    }
                    // 表头不得含表外列（未知 → General 含列名）
                    for header in headers.iter() {
                        if !schema.iter().any(|(name, _)| name == header) {
                            return ExitStatus::General(format!(
                                "CSV header contains unknown column \"{}\" of table {}",
                                header, table
                            ));
                        }
                    }

                    // 先收齐数据行（n 需已知，row k of n 定位）；RFC4180 引号/转义/
                    // 跨行由 csv crate 承载，记录长度不一致按解析错误拒绝
                    let records: Vec<csv::StringRecord> = match reader
                        .records()
                        .collect::<Result<Vec<_>, _>>()
                    {
                        Ok(records) => records,
                        Err(e) => {
                            return ExitStatus::General(format!("failed to parse {}: {}", file, e))
                        }
                    };
                    (schema, col_index, records)
                } else {
                    // 自动建表：推导需全量数据行 → 先收齐（同上预收集语义）
                    let records: Vec<csv::StringRecord> = match reader
                        .records()
                        .collect::<Result<Vec<_>, _>>()
                    {
                        Ok(records) => records,
                        Err(e) => {
                            return ExitStatus::General(format!("failed to parse {}: {}", file, e))
                        }
                    };
                    let names: Vec<String> = headers.iter().map(|h| h.to_string()).collect();
                    let rows: Vec<Vec<Value>> = records
                        .iter()
                        .map(|record| {
                            (0..names.len())
                                .map(|i| csv_field_guess(record.get(i).unwrap_or("")))
                                .collect()
                        })
                        .collect();
                    let inferred = match infer_ctas_column_types(&names, &rows) {
                        Ok(types) => types,
                        Err(PlanError::CtasColumnTypeConflict(detail)) => {
                            // 推导冲突在任何写入前判定（零副作用），General
                            // 点名列名与冲突类型（不做 STRING 宽化）
                            return ExitStatus::General(format!(
                                "cannot infer column types from CSV: {}",
                                detail
                            ));
                        }
                        Err(e) => {
                            return ExitStatus::General(format!(
                                "cannot infer column types from CSV: {}",
                                e
                            ))
                        }
                    };
                    // 建表 DDL（不显式声明主键——新表沿用引擎「未声明主键 →
                    // 首列隐式主键」既有语义：INT 首列重复值以 DuplicateKey
                    // fail-fast 拒绝，FLOAT/STRING 首列重复值合法（非键行语义）；
                    // 保留名/重复列名等常规建表守卫自然生效），失败走既有 SQL
                    // 失败通道（exit 3）且零副作用
                    let columns: Vec<String> = names
                        .iter()
                        .zip(inferred.iter())
                        .map(|(name, ty)| format!("{} {}", quote_ident(name), column_type_sql(ty)))
                        .collect();
                    let ddl = format!(
                        "CREATE TABLE {} ({});",
                        quote_ident(&table),
                        columns.join(", ")
                    );
                    match db.execute_sql(&ddl).await {
                        Ok(SqlOutcome::AffectedRows(_)) => {}
                        Err(error) => {
                            return ExitStatus::Sql(
                                format!("failed to auto-create table {}: {}", table, error.message),
                                None,
                            )
                        }
                        Ok(other) => {
                            return ExitStatus::Sql(
                                format!(
                                    "failed to auto-create table {}: unexpected response {:?}",
                                    table, other
                                ),
                                None,
                            )
                        }
                    }
                    // 恒等列映射：插入转换直接消费推导结果，不重取 catalog
                    //（规避 get_table 大小写归一化二次查询）
                    let schema: Vec<(String, ColumnType)> =
                        names.into_iter().zip(inferred).collect();
                    let col_index: Vec<usize> = (0..schema.len()).collect();
                    (schema, col_index, records)
                };

                let total = records.len();
                let mut imported: u64 = 0;
                for (k, record) in records.iter().enumerate() {
                    let row_no = k + 1;
                    let mut values: Vec<String> = Vec::with_capacity(schema.len());
                    for (i, (_, col_type)) in schema.iter().enumerate() {
                        let field = record.get(col_index[i]).unwrap_or("");
                        match csv_value(field, col_type) {
                            Ok(value) => values.push(sql_literal(&value)),
                            Err(reason) => {
                                return ExitStatus::General(format!(
                                    "row {}: column \"{}\": {}",
                                    row_no, schema[i].0, reason
                                ))
                            }
                        }
                    }
                    // 表名/值序：表名经 quote_ident 包裹（转义名可达；get_table
                    // 比对与错误信息仍用实参原文）；全列 schema 序，不用列清单
                    // 形式（planner INSERT 仅支持全列 VALUES）
                    let insert = format!(
                        "INSERT INTO {} VALUES ({});",
                        quote_ident(&table),
                        values.join(", ")
                    );
                    match db.execute_sql(&insert).await {
                        Ok(SqlOutcome::AffectedRows(count)) => imported += count,
                        Err(error) => {
                            return ExitStatus::Sql(
                                format!(
                                    "import row {} of {} failed: {}",
                                    row_no, total, error.message
                                ),
                                None,
                            )
                        }
                        Ok(other) => {
                            return ExitStatus::Sql(
                                format!(
                                    "import row {} of {} failed: unexpected response {:?}",
                                    row_no, total, other
                                ),
                                None,
                            )
                        }
                    }
                }

                let text = render(kind(format), &[], &QueryPayload::Affected(imported));
                match emit_stdout(&text) {
                    Ok(()) => ExitStatus::Success,
                    Err(e) => ExitStatus::General(e),
                }
            })
        },
        sigint_future,
        sigterm_future,
    )
    .await
}

/// CSV 字段 → 引擎 JSON 值（import 类型转换纯函数）。空字段：非 String 列 →
/// NULL；String 列 → 空串。Bool 大小写不敏感。错误信息含原值，行列上下文
/// 由调用方补充。
fn csv_value(field: &str, col_type: &ColumnType) -> Result<serde_json::Value, String> {
    if field.is_empty() {
        return Ok(match col_type {
            ColumnType::String(_) => serde_json::Value::String(String::new()),
            _ => serde_json::Value::Null,
        });
    }
    match col_type {
        ColumnType::Int => field
            .parse::<i64>()
            .map(serde_json::Value::from)
            .map_err(|_| format!("invalid INT value '{}'", field)),
        ColumnType::Float => field
            .parse::<f64>()
            .map(serde_json::Value::from)
            .map_err(|_| format!("invalid FLOAT value '{}'", field)),
        ColumnType::Bool => match field.to_ascii_lowercase().as_str() {
            "true" => Ok(serde_json::Value::Bool(true)),
            "false" => Ok(serde_json::Value::Bool(false)),
            _ => Err(format!("invalid BOOL value '{}'", field)),
        },
        // MS13: 日期族字段按字符串透传，写入时经 INSERT 强制解析通路落类型
        //（非法值在 INSERT 处报错，fail-fast 既有语义）
        ColumnType::Date | ColumnType::Timestamp => {
            Ok(serde_json::Value::String(field.to_string()))
        }
        ColumnType::String(_) | ColumnType::Decimal { .. } | ColumnType::Blob => {
            Ok(serde_json::Value::String(field.to_string()))
        }
    }
}

/// MS29 T2：CSV 字段 → 推导用引擎 JSON 值（免建表导入的类型猜测纯函数）。
/// 空 → NULL（参与任意类型推导）；i64 → INT；f64 → FLOAT；其余 → STRING。
/// 解析口径与 `csv_value` 同款（`from_str` 语义，不特判 inf/NaN）。
fn csv_field_guess(field: &str) -> Value {
    if field.is_empty() {
        return Value::Null;
    }
    if let Ok(i) = field.parse::<i64>() {
        return Value::Int(i);
    }
    if let Ok(f) = field.parse::<f64>() {
        return Value::Float(f);
    }
    Value::String(field.to_string())
}

/// 生成一表的单行 CREATE TABLE DDL（含结尾分号；schema 与 dump 共用）。
///
/// 列序由调用方保证为 column_index 升序。类型映射 Int→INT / Float→FLOAT /
/// Bool→BOOL / `String(_)`→STRING（planner `convert_data_type` 四族归一，restore
/// 后恒等；存储长度不表达）。标识符恒双引号（内部 `"` 加倍）。约束序
/// PRIMARY KEY → NOT NULL → UNIQUE → DEFAULT。MS24 Iter000 (D7)：声明
/// DEFAULT 的列渲染 ` DEFAULT <literal>`（日期族经 `typed_datetime_literal`
/// 包裹、其余 `sql_literal`、`DEFAULT NULL` 字面渲染）——与 planner
/// TypedString/字面量解析臂往返，dump→restore 保真。
pub(crate) fn create_table_sql(table: &CatalogRow, columns: &[CatalogColumnRow]) -> String {
    let cols: Vec<String> = columns
        .iter()
        .map(|col| {
            let mut part = format!(
                "{} {}",
                quote_ident(&col.column_name),
                column_type_sql(&col.column_type)
            );
            // change 2026-10-03-practical-core-gaps T3 (R5/D3): render
            // PRIMARY KEY only for INTEGER pk columns — a non-INTEGER pk
            // declaration was never enforced (keyless-row semantics), so
            // emitting it would produce DDL that the plan-time honest-
            // constraint face (T2) rejects. INTEGER pk output unchanged.
            // MS61 Iteration 001 (T5-d/S27): AUTOINCREMENT 表在 PK 之后追加
            // 声明——restore 重放该 DDL 经 planner 消费臂重建标记，往返闭合。
            // 非自增表输出逐字节不变。
            // MS66（T6/S10）：渲染门按 catalog `explicit_primary_key` 判据——
            // 显式主键列一律渲染 PRIMARY KEY（含非 INT 类型；T2 已放开计划期
            // 建表面，restore 重放与运行期唯一性由已交付写路径强制）。隐式
            // 通道（explicit=false）保持 INTEGER 形态渲染，输出逐字节不变
            // （AUTOINCREMENT 门序保证非 INT 主键不可能带 AUTOINCREMENT）。
            if col.column_name == table.pk_column
                && (table.explicit_primary_key || matches!(col.column_type, ColumnType::Int))
            {
                part.push_str(" PRIMARY KEY");
                if table.auto_increment {
                    part.push_str(" AUTOINCREMENT");
                }
            }
            if col.not_null {
                part.push_str(" NOT NULL");
            }
            // MS66 Iter002（T9/D10）：UNIQUE 列标志照原样渲染——非 INT 列级
            // UNIQUE 已随扩展唯一约束节声明、持久并在写路径强制，restore 重放
            // 该 DDL 即重建同面约束（不再有「标志为真但从不索引」的形态）。
            // INTEGER UNIQUE 输出逐字节不变。
            if col.unique {
                part.push_str(" UNIQUE");
            }
            if let Some(default) = &col.default_value {
                let json = crate::result::value_to_json(default.clone());
                let literal = match col.column_type {
                    ColumnType::Date | ColumnType::Timestamp => {
                        typed_datetime_literal(&json, &col.column_type)
                    }
                    _ => sql_literal(&json),
                };
                part.push_str(&format!(" DEFAULT {literal}"));
            }
            part
        })
        .collect();
    let column_names: Vec<&str> = columns.iter().map(|col| col.column_name.as_str()).collect();
    format!(
        "CREATE TABLE {} ({});",
        quote_ident(&table.table_name),
        render_table_body(table, &cols, &column_names)
    )
}

/// 列清单 join 后的表体：MS63 Iter003（D11/T8）——持久化 CHECK 约束按
/// 声明序渲染为 `CONSTRAINT "<name>" CHECK (<expr 原文>)`（名字经
/// `quote_ident`，expr 不归一化不重排），插在列清单之后、右括号之前。
/// restore 经 plan_stage 重放该 DDL，由建表具名表级提取臂消费——约束随之
/// 重建（往返幂等依赖 `Expr::to_string()` 的 parse→Display 不动点）。空
/// 清单不产出任何字符：无 CHECK 表输出逐字节不变（S13）。
/// MS66 Iter002（T9/D10）：扩展唯一约束节的组合登记项按登记序渲染为
/// `UNIQUE ("a", "b")`（列名经 `quote_ident`，键列升序）——restore 重放
/// 经组合 UNIQUE 计划携带臂重建同一扩展登记；无组合登记的表输出逐字节
/// 不变。单列标志 UNIQUE 走列级渲染，不经本段。
fn render_table_body(table: &CatalogRow, cols: &[String], column_names: &[&str]) -> String {
    let mut body = cols.join(", ");
    for constraint in &table.unique_constraints {
        if constraint.columns.len() < 2 {
            continue;
        }
        let names: Vec<String> = constraint
            .columns
            .iter()
            .map(|&c| {
                column_names
                    .get(c as usize)
                    .map(|name| quote_ident(name))
                    .unwrap_or_default()
            })
            .collect();
        body.push_str(&format!(", UNIQUE ({})", names.join(", ")));
    }
    for check in &table.checks {
        body.push_str(&format!(
            ", CONSTRAINT {} CHECK ({})",
            quote_ident(&check.name),
            check.expr
        ));
    }
    body
}

fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// schema/dump DDL 与 stats/profile 输出的列类型渲染——SQL 标准长名
/// （ISS12：INT→INTEGER、STRING→TEXT、BOOL→BOOLEAN；FLOAT/DATE/TIMESTAMP
/// 不变）。解析器接受长名，dump→restore 往返与多代幂等保持。
/// MS61 Iteration 002 (T6-a)：词表单源化到 `page_format::ColumnType::sql_name`，
/// 本函数只转发——cli 三消费面输出逐字节不变。
fn column_type_sql(column_type: &ColumnType) -> String {
    column_type.sql_name()
}

fn blob_sql_literal(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Null => "NULL".to_string(),
        serde_json::Value::String(hex) => format!("X'{hex}'"),
        other => sql_literal(other),
    }
}

/// resolve + 库文件存在检查；命中已有 schema/dump 先例（General exit 1）。
fn resolve_existing_db(db: &str) -> Result<std::path::PathBuf, ExitStatus> {
    let db_path = match resolve::resolve_db_path(db) {
        Ok(p) => p,
        Err(e) => return Err(ExitStatus::General(e)),
    };
    if !db_path.exists() {
        return Err(ExitStatus::General(format!(
            "{} does not exist",
            db_path.display()
        )));
    }
    Ok(db_path)
}

/// 三分析命令拉取全表行 + schema 列（名称, 类型）；列序 = schema 列序（catalog
/// `column_index` 升序）。错误经 SQL 失败面（exit 3）由调用方经 `sql_failure_status`
/// 映射——不复用 `select_all_rows` 的 General 臂（dump 语义）。
async fn fetch_table_rows(
    db: &Database,
    table: &str,
) -> Result<(Vec<(String, ColumnType)>, Vec<Vec<serde_json::Value>>), String> {
    let catalog = db.table_manager.catalog();
    let mut columns = catalog
        .scan_columns(table)
        .await
        .map_err(|e| format!("failed to scan catalog: {}", e))?;
    columns.sort_by_key(|col| col.column_index);
    let col_pairs: Vec<(String, ColumnType)> = columns
        .iter()
        .map(|col| (col.column_name.clone(), col.column_type.clone()))
        .collect();
    let sql = select_all_sql(table);
    let statements = parse_stage(&sql)
        .await
        .map_err(|e| format!("failed to fetch rows from {table}: {e}"))?;
    let Some(stmt) = statements.first() else {
        return Err(format!(
            "failed to fetch rows from {table}: empty statement list"
        ));
    };
    let stmt_text = stmt.to_string();
    let plan = plan_stage(db, &stmt_text, stmt)
        .await
        .map_err(|e| format!("failed to fetch rows from {table}: {e}"))?;
    match execute_stage(db, plan).await {
        Ok(SqlOutcome::Rows { rows, .. }) => Ok((
            col_pairs,
            rows.into_iter()
                .map(|row| row.into_iter().map(value_to_json).collect())
                .collect(),
        )),
        Err(error) => Err(format!(
            "failed to fetch rows from {table}: {}",
            error.message
        )),
        Ok(other) => Err(format!(
            "failed to fetch rows from {table}: unexpected response {:?}",
            other
        )),
    }
}

/// 分析命令的 SELECT * SQL（含 quote_ident 转义，与 dump/select_all_rows 一致）。
fn select_all_sql(table: &str) -> String {
    format!("SELECT * FROM {}", quote_ident(table))
}

/// 分析行集渲染 + emit_stdout（render 四态 + 退出码 0/1）。
fn render_rows(
    format: Option<FormatArg>,
    columns: &[String],
    rows: Vec<Vec<serde_json::Value>>,
) -> ExitStatus {
    let text = render(kind(format), columns, &QueryPayload::Rows(rows));
    match emit_stdout(&text) {
        Ok(()) => ExitStatus::Success,
        Err(e) => ExitStatus::General(e),
    }
}

/// `stats <db> <table>`：全量拉取后 CLI 侧计算每列行数/null率/distinct/
/// min/max/分位数；分位数仅数值列（升序、p50 偶数双值平均、p90/p99 最近邻秩）。
pub(super) async fn stats(
    db: &str,
    table: &str,
    format: Option<FormatArg>,
    key: Option<&str>,
    lock_wait: Option<Duration>,
) -> ExitStatus {
    let db_path = match resolve_existing_db(db) {
        Ok(p) => p,
        Err(status) => return status,
    };
    let table = table.to_string();
    super::execute_command_inner(
        &db_path,
        key,
        lock_wait,
        move |db| {
            Box::pin(async move {
                let (columns, rows) = match fetch_table_rows(db, &table).await {
                    Ok(v) => v,
                    Err(e) => {
                        return super::sql_failure_status(
                            1,
                            1,
                            &e,
                            &select_all_sql(&table),
                            false,
                            None,
                        )
                    }
                };
                let out_rows = compute_stats_rows(&columns, &rows);
                let header: Vec<String> = [
                    "column",
                    "type",
                    "row_count",
                    "null_rate",
                    "distinct",
                    "min",
                    "max",
                    "p50",
                    "p90",
                    "p99",
                ]
                .iter()
                .map(|s| s.to_string())
                .collect();
                render_rows(format, &header, out_rows)
            })
        },
        sigint_future,
        sigterm_future,
    )
    .await
}

/// stats 每列统计行（pure：可单测）。日期族 min/max 按 DA5 字符串字典序 =
/// 时间序；Bool false<true；空表零除保护 → null。
pub(super) fn compute_stats_rows(
    columns: &[(String, ColumnType)],
    rows: &[Vec<serde_json::Value>],
) -> Vec<Vec<serde_json::Value>> {
    let mut out = Vec::with_capacity(columns.len());
    for (idx, (name, col_type)) in columns.iter().enumerate() {
        let total = rows.len();
        let null_count = rows
            .iter()
            .filter(|r| r.get(idx).map(|v| v.is_null()).unwrap_or(true))
            .count();
        let null_rate = if total == 0 {
            100.0_f64
        } else {
            round2(null_count as f64 / total as f64 * 100.0)
        };
        let distinct: usize = rows
            .iter()
            .filter_map(|r| r.get(idx))
            .filter(|v| !v.is_null())
            .collect::<std::collections::HashSet<_>>()
            .len();
        let (min, max) = column_min_max(col_type, rows.iter().filter_map(|r| r.get(idx)));
        let (p50, p90, p99) = if matches!(col_type, ColumnType::Int | ColumnType::Float) {
            column_percentiles(rows.iter().filter_map(|r| r.get(idx)))
        } else {
            (None, None, None)
        };
        out.push(vec![
            serde_json::Value::String(name.clone()),
            serde_json::Value::String(column_type_sql(col_type).to_string()),
            serde_json::json!(total as i64),
            json_number(null_rate),
            serde_json::json!(distinct as i64),
            min.unwrap_or(serde_json::Value::Null),
            max.unwrap_or(serde_json::Value::Null),
            p50.map(json_number).unwrap_or(serde_json::Value::Null),
            p90.map(json_number).unwrap_or(serde_json::Value::Null),
            p99.map(json_number).unwrap_or(serde_json::Value::Null),
        ]);
    }
    out
}

/// f64 → JSON 数字：能精确表示为 i64 时输出整数，否则 f64（NaN/Inf → Null）。
fn json_number(x: f64) -> serde_json::Value {
    if !x.is_finite() {
        return serde_json::Value::Null;
    }
    if x.fract() == 0.0 && x >= i64::MIN as f64 && x < (i64::MAX as f64 + 1.0) {
        serde_json::json!(x as i64)
    } else {
        serde_json::Number::from_f64(x)
            .map(serde_json::Value::Number)
            .unwrap_or(serde_json::Value::Null)
    }
}

/// 二位小数四舍五入。
fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

/// 列 min/max（None = 全 null / 类型不可比）。全 null 列返回 (None, None)。
fn column_min_max<'a>(
    col_type: &ColumnType,
    values: impl Iterator<Item = &'a serde_json::Value>,
) -> (Option<serde_json::Value>, Option<serde_json::Value>) {
    let mut min: Option<serde_json::Value> = None;
    let mut max: Option<serde_json::Value> = None;
    for v in values {
        if v.is_null() {
            continue;
        }
        let comparable = match col_type {
            ColumnType::Int => v.as_i64().map(serde_json::Value::from),
            ColumnType::Float => v
                .as_f64()
                .and_then(serde_json::Number::from_f64)
                .map(serde_json::Value::Number),
            ColumnType::Bool => v.as_bool().map(serde_json::Value::Bool),
            ColumnType::String(_) | ColumnType::Date | ColumnType::Timestamp => {
                v.as_str().map(|s| serde_json::Value::String(s.to_string()))
            }
            ColumnType::Decimal { .. } | ColumnType::Blob => None,
        };
        let Some(c) = comparable else { continue };
        min = Some(match &min {
            None => c.clone(),
            Some(cur) => {
                if json_lt(&c, cur) {
                    c.clone()
                } else {
                    cur.clone()
                }
            }
        });
        max = Some(match &max {
            None => c.clone(),
            Some(cur) => {
                if json_gt(&c, cur) {
                    c.clone()
                } else {
                    cur.clone()
                }
            }
        });
    }
    (min, max)
}

fn json_lt(a: &serde_json::Value, b: &serde_json::Value) -> bool {
    match (a, b) {
        (serde_json::Value::Number(x), serde_json::Value::Number(y)) => {
            let x = x.as_f64().unwrap_or(f64::NAN);
            let y = y.as_f64().unwrap_or(f64::NAN);
            x < y
        }
        (serde_json::Value::String(x), serde_json::Value::String(y)) => x < y,
        (serde_json::Value::Bool(x), serde_json::Value::Bool(y)) => !x && *y,
        // 类型不可比的列不进 column_min_max；同列调用语义保证类型一致
        _ => false,
    }
}

fn json_gt(a: &serde_json::Value, b: &serde_json::Value) -> bool {
    match (a, b) {
        (serde_json::Value::Number(x), serde_json::Value::Number(y)) => {
            let x = x.as_f64().unwrap_or(f64::NAN);
            let y = y.as_f64().unwrap_or(f64::NAN);
            x > y
        }
        (serde_json::Value::String(x), serde_json::Value::String(y)) => x > y,
        (serde_json::Value::Bool(x), serde_json::Value::Bool(y)) => *x && !y,
        _ => false,
    }
}

/// 数值列分位数（f64 列集）。p50 偶数双值平均、p90/p99 最近邻秩。
/// 全 null → (None, None, None)。
fn column_percentiles<'a>(
    values: impl Iterator<Item = &'a serde_json::Value>,
) -> (Option<f64>, Option<f64>, Option<f64>) {
    let mut nums: Vec<f64> = values
        .filter_map(|v| v.as_f64())
        .filter(|f| f.is_finite())
        .collect();
    if nums.is_empty() {
        return (None, None, None);
    }
    nums.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = nums.len();
    let p50 = if n % 2 == 1 {
        nums[n / 2]
    } else {
        let lo = nums[n / 2 - 1];
        let hi = nums[n / 2];
        round2((lo + hi) / 2.0)
    };
    let rank = |p: f64| -> f64 {
        let r = (p * n as f64 / 100.0).ceil() as usize;
        nums[r.min(n).saturating_sub(1)]
    };
    (Some(p50), Some(rank(90.0)), Some(rank(99.0)))
}

/// `sample <db> <table> [N]`：全量拉取后 reservoir sampling（rand 0.8）。
/// N 缺省 10；N=0 用法错 exit 2（手动校验）。
pub(super) async fn sample(
    db: &str,
    table: &str,
    n: Option<usize>,
    format: Option<FormatArg>,
    key: Option<&str>,
    lock_wait: Option<Duration>,
) -> ExitStatus {
    if let Some(0) = n {
        return ExitStatus::Usage("sample size N must be at least 1".to_string());
    }
    let n = n.unwrap_or(10);
    let db_path = match resolve_existing_db(db) {
        Ok(p) => p,
        Err(status) => return status,
    };
    let table = table.to_string();
    super::execute_command_inner(
        &db_path,
        key,
        lock_wait,
        move |db| {
            Box::pin(async move {
                let (columns, rows) = match fetch_table_rows(db, &table).await {
                    Ok(v) => v,
                    Err(e) => {
                        return super::sql_failure_status(
                            1,
                            1,
                            &e,
                            &select_all_sql(&table),
                            false,
                            None,
                        )
                    }
                };
                let sampled = reservoir_sample(rows, n);
                let header: Vec<String> = columns.iter().map(|(n, _)| n.clone()).collect();
                render_rows(format, &header, sampled)
            })
        },
        sigint_future,
        sigterm_future,
    )
    .await
}

/// 标准 reservoir sampling（前 N 直接收取，其后以 i/N 概率换出）——rand 0.8
/// `thread_rng` + `gen_range(0..=i)`。M ≤ N 时直接返回全部行。
fn reservoir_sample(rows: Vec<Vec<serde_json::Value>>, n: usize) -> Vec<Vec<serde_json::Value>> {
    let total = rows.len();
    if total <= n {
        return rows;
    }
    use rand::Rng;
    let mut rng = rand::thread_rng();
    let mut reservoir = Vec::with_capacity(n);
    let mut iter = rows.into_iter().enumerate();
    for _ in 0..n {
        if let Some((_, row)) = iter.next() {
            reservoir.push(row);
        } else {
            return reservoir;
        }
    }
    // 此后每行以 1/(n+i) 概率换入（0..=(n+i-1) 含下界上界随机索引 j，j<n 则换）
    for (i, (_, row)) in iter.enumerate() {
        let j = rng.gen_range(0..=(n + i));
        if j < n {
            reservoir[j] = row;
        }
    }
    reservoir
}

/// `profile <db> <table>`：每列类型/min/max/String 列 top-k（k 默认 5 上限 20）。
/// top-k 频次降序、并列字典序升序、排除 NULL。
pub(super) async fn profile(
    db: &str,
    table: &str,
    top: Option<usize>,
    format: Option<FormatArg>,
    key: Option<&str>,
    lock_wait: Option<Duration>,
) -> ExitStatus {
    let k = top.unwrap_or(5);
    if !(1..=20).contains(&k) {
        return ExitStatus::Usage("--top must be between 1 and 20".to_string());
    }
    let db_path = match resolve_existing_db(db) {
        Ok(p) => p,
        Err(status) => return status,
    };
    let table = table.to_string();
    super::execute_command_inner(
        &db_path,
        key,
        lock_wait,
        move |db| {
            Box::pin(async move {
                let (columns, rows) = match fetch_table_rows(db, &table).await {
                    Ok(v) => v,
                    Err(e) => {
                        return super::sql_failure_status(
                            1,
                            1,
                            &e,
                            &select_all_sql(&table),
                            false,
                            None,
                        )
                    }
                };
                let out_rows = compute_profile_rows(&columns, &rows, k);
                let header: Vec<String> = ["column", "type", "min", "max", "top_k"]
                    .iter()
                    .map(|s| s.to_string())
                    .collect();
                render_rows(format, &header, out_rows)
            })
        },
        sigint_future,
        sigterm_future,
    )
    .await
}

/// profile 每列画像行（pure）。top_k 仅 String 列：频次降序 + 并列字典序升序。
pub(super) fn compute_profile_rows(
    columns: &[(String, ColumnType)],
    rows: &[Vec<serde_json::Value>],
    k: usize,
) -> Vec<Vec<serde_json::Value>> {
    let mut out = Vec::with_capacity(columns.len());
    for (idx, (name, col_type)) in columns.iter().enumerate() {
        let (min, max) = column_min_max(col_type, rows.iter().filter_map(|r| r.get(idx)));
        let top_k = if matches!(col_type, ColumnType::String(_)) {
            Some(top_k_string(rows.iter().filter_map(|r| r.get(idx)), k))
        } else {
            None
        };
        out.push(vec![
            serde_json::Value::String(name.clone()),
            serde_json::Value::String(column_type_sql(col_type).to_string()),
            min.unwrap_or(serde_json::Value::Null),
            max.unwrap_or(serde_json::Value::Null),
            top_k
                .map(serde_json::Value::String)
                .unwrap_or(serde_json::Value::Null),
        ]);
    }
    out
}

/// String 列 top-k：频次降序 + 并列字典序升序，取前 k，格式 `v(c), v(c)`。
fn top_k_string<'a>(values: impl Iterator<Item = &'a serde_json::Value>, k: usize) -> String {
    let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for v in values {
        if v.is_null() {
            continue;
        }
        if let Some(s) = v.as_str() {
            *counts.entry(s.to_string()).or_insert(0) += 1;
        }
    }
    let mut entries: Vec<(String, usize)> = counts.into_iter().collect();
    entries.sort_by(|(a, ac), (b, bc)| bc.cmp(ac).then_with(|| a.cmp(b)));
    entries
        .into_iter()
        .take(k)
        .map(|(v, c)| format!("{v}({c})"))
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::catalog::{CatalogColumnRow, CatalogRow};

    fn table(name: &str, pk: &str) -> CatalogRow {
        CatalogRow {
            table_name: name.to_string(),
            data_page_head: 2,
            index_root_page_id: 0,
            pk_index: 0,
            pk_column: pk.to_string(),
            column_count: 2,
            data_page_tail: 2,
            unique_roots: Vec::new(),
            secondary_indexes: Vec::new(),
            kind: crate::storage::CatalogKind::Table,
            view_sql: None,
            explicit_primary_key: false,
            // MS61 Iteration 001：非自增表夹具——DDL 渲染不追加 AUTOINCREMENT。
            auto_increment: false,
            // MS63：无约束表夹具。MS66：无扩展唯一登记。
            checks: Vec::new(),
            unique_constraints: Vec::new(),
        }
    }

    fn column(
        index: u32,
        name: &str,
        t: ColumnType,
        not_null: bool,
        unique: bool,
    ) -> CatalogColumnRow {
        CatalogColumnRow {
            table_name: "t".to_string(),
            column_index: index,
            column_name: name.to_string(),
            column_type: t,
            not_null,
            unique,
            default_value: None,
        }
    }

    #[test]
    fn ddl_generator_renders_types_and_constraints() {
        let t = table("users", "id");
        let columns = vec![
            column(0, "id", ColumnType::Int, false, false),
            column(1, "name", ColumnType::String(255), true, false),
        ];

        let ddl = create_table_sql(&t, &columns);
        assert!(
            ddl.contains("CREATE TABLE \"users\""),
            "table ident must be quoted: {ddl}"
        );
        assert!(
            ddl.contains("\"id\" INTEGER PRIMARY KEY"),
            "PK must be an inline column constraint: {ddl}"
        );
        assert!(
            ddl.contains("\"name\" TEXT NOT NULL"),
            "NOT NULL must be rendered: {ddl}"
        );
        assert!(
            !ddl.contains("255"),
            "storage-side String length must not leak into DDL: {ddl}"
        );
    }

    #[test]
    fn ddl_generator_quotes_and_orders_constraints() {
        // change 2026-10-03-practical-core-gaps T3：PRIMARY KEY 仅对 INTEGER
        // pk 列渲染——夹具 pk 列保持 INTEGER（本测试面为引号转义与约束序；
        // ISS12：类型名渲染标准长名）。
        let t = table("we\"ird", "pk");
        let columns = vec![column(0, "pk", ColumnType::Int, true, true)];

        let ddl = create_table_sql(&t, &columns);
        assert_eq!(
            ddl,
            "CREATE TABLE \"we\"\"ird\" (\"pk\" INTEGER PRIMARY KEY NOT NULL UNIQUE);"
        );
    }

    /// MS24 Iter000 (D7): DEFAULT 渲染——非日期族经 sql_literal、日期族
    /// typed 字面量包裹、DEFAULT NULL 字面渲染、无 DEFAULT 不渲染。
    #[test]
    fn ddl_generator_renders_defaults() {
        let t = table("t", "id");
        let mut with_default = column(1, "name", ColumnType::String(255), false, false);
        with_default.default_value = Some(crate::executor::Value::String("anon".to_string()));
        let mut with_null_default = column(2, "note", ColumnType::Int, false, false);
        with_null_default.default_value = Some(crate::executor::Value::Null);
        let mut with_date_default = column(3, "d", ColumnType::Date, false, false);
        with_date_default.default_value = Some(crate::executor::Value::Date(0));
        let mut with_ts_default = column(4, "ts", ColumnType::Timestamp, false, false);
        with_ts_default.default_value = Some(crate::executor::Value::Timestamp(0));

        let ddl = create_table_sql(
            &t,
            &[
                column(0, "id", ColumnType::Int, false, false),
                with_default,
                with_null_default,
                with_date_default,
                with_ts_default,
            ],
        );
        assert!(
            ddl.contains("\"name\" TEXT DEFAULT 'anon'"),
            "String DEFAULT must render: {ddl}"
        );
        assert!(
            ddl.contains("\"note\" INTEGER DEFAULT NULL"),
            "DEFAULT NULL must render literally: {ddl}"
        );
        assert!(
            ddl.contains("\"d\" DATE DEFAULT DATE '0001-01-01'"),
            "Date DEFAULT must render as typed literal: {ddl}"
        );
        assert!(
            ddl.contains("\"ts\" TIMESTAMP DEFAULT TIMESTAMP '1970-01-01 00:00:00'"),
            "Timestamp DEFAULT must render as typed literal: {ddl}"
        );
        assert!(
            !ddl.contains("\"id\" INT DEFAULT"),
            "no-default column must not render a DEFAULT clause: {ddl}"
        );
    }

    #[test]
    fn sql_literal_escaping() {
        use serde_json::json;
        assert_eq!(sql_literal(&json!(null)), "NULL");
        assert_eq!(sql_literal(&json!(true)), "TRUE");
        assert_eq!(sql_literal(&json!(false)), "FALSE");
        assert_eq!(sql_literal(&json!(42)), "42");
        assert_eq!(sql_literal(&json!(-7)), "-7");
        assert_eq!(sql_literal(&json!(3.5)), "3.5");
        assert_eq!(sql_literal(&json!(-0.25)), "-0.25");
        assert_eq!(sql_literal(&json!("it's")), "'it''s'");
        assert_eq!(sql_literal(&json!("")), "''");
    }

    #[test]
    fn csv_value_conversion() {
        use serde_json::json;
        assert_eq!(csv_value("42", &ColumnType::Int).unwrap(), json!(42));
        assert_eq!(csv_value("-7", &ColumnType::Int).unwrap(), json!(-7));
        assert!(csv_value("1.5", &ColumnType::Int).is_err());
        assert_eq!(csv_value("3.5", &ColumnType::Float).unwrap(), json!(3.5));
        assert!(csv_value("1,5", &ColumnType::Float).is_err());
        assert_eq!(csv_value("TRUE", &ColumnType::Bool).unwrap(), json!(true));
        assert_eq!(csv_value("False", &ColumnType::Bool).unwrap(), json!(false));
        assert!(csv_value("yes", &ColumnType::Bool).is_err());
        assert_eq!(
            csv_value("it's", &ColumnType::String(255)).unwrap(),
            json!("it's")
        );
        // 空字段：非 String 列 → NULL；String 列 → 空串
        assert_eq!(
            csv_value("", &ColumnType::Int).unwrap(),
            serde_json::Value::Null
        );
        assert_eq!(
            csv_value("", &ColumnType::Bool).unwrap(),
            serde_json::Value::Null
        );
        assert_eq!(csv_value("", &ColumnType::String(255)).unwrap(), json!(""));
        // 非法值错误信息含原值
        let err = csv_value("abc", &ColumnType::Int).unwrap_err();
        assert!(
            err.contains("abc"),
            "error must contain original value: {err}"
        );
    }
}
