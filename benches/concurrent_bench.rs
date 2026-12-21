mod common;

use common::*;
use criterion::{criterion_group, criterion_main, BenchmarkId, Criterion, Throughput};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::Arc;

static CONCURRENT_COUNTER: AtomicI64 = AtomicI64::new(0);

fn bench_concurrent_read(c: &mut Criterion) {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (path, db) = rt.block_on(async {
        let (p, d) = setup_db().await;
        create_test_table(&d).await;
        insert_rows(&d, 0, 1000).await;
        (p, d)
    });

    let mut group = c.benchmark_group("concurrent_read");
    for concurrency in [1usize, 4, 8, 16, 32] {
        group.throughput(Throughput::Elements(concurrency as u64 * 50));
        group.bench_function(BenchmarkId::new("select", concurrency), |b| {
            b.to_async(&rt).iter(|| {
                let db = db.clone();
                async move {
                    let mut handles = vec![];
                    for _ in 0..concurrency {
                        let db = db.clone();
                        handles.push(tokio::spawn(async move {
                            for i in 0..50i64 {
                                let _ = db
                                    .execute_sql(&format!(
                                        "SELECT * FROM bench WHERE id = {}",
                                        i % 1000
                                    ))
                                    .await;
                            }
                        }));
                    }
                    for h in handles {
                        let _ = h.await;
                    }
                }
            });
        });
    }
    group.finish();
    cleanup_db(&path);
}

/// 默认 RR auto-commit 写语句在独占写闸门下串行执行（MS69 T4/ISS85）：本组
/// 测得的是串行化后的写入吞吐。
fn bench_concurrent_write(c: &mut Criterion) {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (path, db) = rt.block_on(async {
        let (p, d) = setup_db().await;
        create_test_table(&d).await;
        (p, d)
    });

    let mut group = c.benchmark_group("concurrent_write");
    for concurrency in [1usize, 4, 8, 16] {
        group.throughput(Throughput::Elements(concurrency as u64 * 50));
        group.bench_function(BenchmarkId::new("insert", concurrency), |b| {
            b.to_async(&rt).iter(|| {
                let db = db.clone();
                let base = CONCURRENT_COUNTER.fetch_add(concurrency as i64 * 50, Ordering::SeqCst);
                async move {
                    let mut handles = vec![];
                    for t in 0..concurrency {
                        let db = db.clone();
                        let start = base + (t as i64) * 50;
                        handles.push(tokio::spawn(async move {
                            for i in 0..50i64 {
                                let _ = db
                                    .execute_sql(&format!(
                                        "INSERT INTO bench VALUES ({}, 'user_{}', {})",
                                        start + i,
                                        start + i,
                                        (start + i) * 10
                                    ))
                                    .await;
                            }
                        }));
                    }
                    for h in handles {
                        let _ = h.await;
                    }
                }
            });
        });
    }
    group.finish();
    cleanup_db(&path);
}

/// 混合读写组：写语句在默认 RR 下沿独占写闸门串行（MS69 T4/ISS85），读语句
/// 不取写闸门。
fn bench_concurrent_mixed(c: &mut Criterion) {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (path, db) = rt.block_on(async {
        let (p, d) = setup_db().await;
        create_test_table(&d).await;
        insert_rows(&d, 0, 500).await;
        (p, d)
    });

    let mut group = c.benchmark_group("concurrent_mixed");
    for concurrency in [1usize, 4, 8, 16] {
        group.throughput(Throughput::Elements(concurrency as u64 * 100));
        group.bench_function(BenchmarkId::new("80r_20w", concurrency), |b| {
            b.to_async(&rt).iter(|| {
                let db = db.clone();
                let base = CONCURRENT_COUNTER.fetch_add(concurrency as i64 * 20, Ordering::SeqCst);
                async move {
                    let mut handles = vec![];
                    for t in 0..concurrency {
                        let db = db.clone();
                        let write_start = base + (t as i64) * 20;
                        handles.push(tokio::spawn(async move {
                            for i in 0..80i64 {
                                let _ = db
                                    .execute_sql(&format!(
                                        "SELECT * FROM bench WHERE id = {}",
                                        i % 500
                                    ))
                                    .await;
                            }
                            for i in 0..20i64 {
                                let _ = db
                                    .execute_sql(&format!(
                                        "INSERT INTO bench VALUES ({}, 'user_{}', {})",
                                        write_start + i,
                                        write_start + i,
                                        (write_start + i) * 10
                                    ))
                                    .await;
                            }
                        }));
                    }
                    for h in handles {
                        let _ = h.await;
                    }
                }
            });
        });
    }
    group.finish();
    cleanup_db(&path);
}

fn bench_concurrent_conflict(c: &mut Criterion) {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (path, db) = rt.block_on(async {
        let (p, d) = setup_db().await;
        create_test_table(&d).await;
        insert_rows(&d, 0, 10).await;
        (p, d)
    });

    let mut group = c.benchmark_group("concurrent_conflict");
    for concurrency in [4usize, 8, 16] {
        group.throughput(Throughput::Elements(concurrency as u64 * 50));
        group.bench_function(BenchmarkId::new("update_same_rows", concurrency), |b| {
            b.to_async(&rt).iter(|| {
                let db = db.clone();
                async move {
                    let mut handles = vec![];
                    for _ in 0..concurrency {
                        let db = db.clone();
                        handles.push(tokio::spawn(async move {
                            for i in 0..50i64 {
                                let row_id = i % 10;
                                let _ = db
                                    .execute_sql(&format!(
                                        "UPDATE bench SET value = value + 1 WHERE id = {}",
                                        row_id
                                    ))
                                    .await;
                            }
                        }));
                    }
                    for h in handles {
                        let _ = h.await;
                    }
                }
            });
        });

        // 显式 RepeatableRead 同行冲突重试：真实 begin/execute_in_tx/commit
        // 入口；仅 SQLSTATE 40001 时回滚（commit 的 40001 已由其毒化分支整笔
        // 回滚）并新建事务重试，其他错误直接 panic。每 worker 固定成功提交
        // 次数，保证 --test 冒烟有界终止。吞吐元素 = 成功提交数；原子计数器
        // 同时记录成功提交数与 40001 冲突重试数。
        const EXPLICIT_RR_COMMITS_PER_WORKER: u64 = 10;
        group.throughput(Throughput::Elements(
            concurrency as u64 * EXPLICIT_RR_COMMITS_PER_WORKER,
        ));
        group.bench_function(BenchmarkId::new("explicit_rr_retry", concurrency), |b| {
            b.to_async(&rt).iter(|| {
                let db = db.clone();
                async move {
                    let successes = Arc::new(AtomicU64::new(0));
                    let retries = Arc::new(AtomicU64::new(0));
                    let mut handles = vec![];
                    for _ in 0..concurrency {
                        let db = db.clone();
                        let successes = successes.clone();
                        let retries = retries.clone();
                        handles.push(tokio::spawn(async move {
                            let mut committed = 0u64;
                            let mut attempt = 0i64;
                            while committed < EXPLICIT_RR_COMMITS_PER_WORKER {
                                let tx = db
                                    .begin()
                                    .await
                                    .unwrap_or_else(|e| panic!("explicit RR begin failed: {e:?}"));
                                let row_id = attempt % 10;
                                attempt += 1;
                                let sql = format!(
                                    "UPDATE bench SET value = value + 1 WHERE id = {row_id}"
                                );
                                match db.execute_in_tx(&sql, &tx).await {
                                    Ok(_) => match db.commit(tx).await {
                                        Ok(()) => {
                                            committed += 1;
                                            successes.fetch_add(1, Ordering::Relaxed);
                                        }
                                        Err(err) if err.sqlstate() == Some("40001") => {
                                            retries.fetch_add(1, Ordering::Relaxed);
                                        }
                                        Err(err) => {
                                            panic!("explicit RR commit failed: {err:?}")
                                        }
                                    },
                                    Err(err) if err.sqlstate.as_deref() == Some("40001") => {
                                        retries.fetch_add(1, Ordering::Relaxed);
                                        db.rollback(tx).await.unwrap_or_else(|e| {
                                            panic!("explicit RR rollback after 40001 failed: {e:?}")
                                        });
                                    }
                                    Err(err) => {
                                        panic!("explicit RR update failed: {err:?}")
                                    }
                                }
                            }
                        }));
                    }
                    for h in handles {
                        h.await.expect("explicit RR worker must not panic");
                    }
                    let successes = successes.load(Ordering::Relaxed);
                    let retries = retries.load(Ordering::Relaxed);
                    assert_eq!(
                        successes,
                        concurrency as u64 * EXPLICIT_RR_COMMITS_PER_WORKER,
                        "every worker must reach its successful commit count"
                    );
                    std::hint::black_box((successes, retries));
                }
            });
        });
    }
    group.finish();
    cleanup_db(&path);
}

criterion_group!(
    benches,
    bench_concurrent_read,
    bench_concurrent_write,
    bench_concurrent_mixed,
    bench_concurrent_conflict,
);
criterion_main!(benches);
