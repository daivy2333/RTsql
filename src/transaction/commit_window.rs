//! MS70 Iteration 002（T5 / design D3/D6）：提交窗测试支撑——按 WAL 路径
//! 限定的两枚受控暂停点（沿用 `group_window.rs` 形态：静态 map、一次消费、
//! 未布防零行为、`AtomicBool reached` + `Notify release`、无运行身份字段）。
//!
//! - **入队前窗 `BEFORE_DURABLE`**：`CommitTxn` 记录与等待者尚未交给 WAL
//!   缓冲，事务仍归调用方；在此丢弃提交 future 不得产生 `CommitTxn`。
//! - **持久后窗 `AFTER_DURABLE`**：`CommitTxn` 已确认持久、可见性标记未做；
//!   在此丢弃提交 future 不得丢失终局或写成未提交。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

/// 暂停点句柄——测试用它观察「窗口已被到达」并放行。
pub struct CommitWindowGate {
    /// 提交路径是否已停在窗口内（可观察锚点）。
    reached: AtomicBool,
    /// 放行信号。`notify_one` 在无等待者时保留一个许可 ⇒ 放行先于到达也不
    /// 会把提交路径永久卡在窗口里。
    release: Notify,
}

impl CommitWindowGate {
    /// 提交路径是否已停在窗口内。
    pub fn reached(&self) -> bool {
        self.reached.load(Ordering::SeqCst)
    }

    /// 放行停在窗口内的提交路径。
    pub fn release(&self) {
        self.release.notify_one();
    }

    async fn park(&self) {
        self.reached.store(true, Ordering::SeqCst);
        self.release.notified().await;
    }
}

type ArmedMap = Mutex<Option<HashMap<PathBuf, Arc<CommitWindowGate>>>>;

static BEFORE_DURABLE_ARMED: ArmedMap = Mutex::new(None);
static AFTER_DURABLE_ARMED: ArmedMap = Mutex::new(None);

/// 数据库路径统一转换为 WAL 路径键（与 `WALBuffer::wal_path()` 同源）。
fn wal_key(db_path: &Path) -> PathBuf {
    db_path.with_extension("wal")
}

fn arm(map: &ArmedMap, db_path: &Path) -> Arc<CommitWindowGate> {
    let gate = Arc::new(CommitWindowGate {
        reached: AtomicBool::new(false),
        release: Notify::new(),
    });
    let mut guard = map.lock().unwrap();
    guard
        .get_or_insert_with(HashMap::new)
        .insert(wal_key(db_path), gate.clone());
    gate
}

async fn pause(map: &ArmedMap, wal_path: &Path) {
    let gate = {
        let mut guard = map.lock().unwrap();
        match guard.as_mut() {
            Some(armed) => armed.remove(wal_path),
            None => None,
        }
    };
    if let Some(gate) = gate {
        gate.park().await;
    }
}

/// 布防「`CommitTxn` 入队前」窗口（数据库路径限定、一次消费、默认不生效）。
pub fn arm_commit_before_durable(db_path: &Path) -> Arc<CommitWindowGate> {
    arm(&BEFORE_DURABLE_ARMED, db_path)
}

/// 消费入队前窗（一次消费；未布防时立即返回）。
pub(crate) async fn pause_before_durable(wal_path: &Path) {
    pause(&BEFORE_DURABLE_ARMED, wal_path).await;
}

/// 布防「`CommitTxn` 确认持久后、可见性标记前」窗口（路径限定、一次消费、
/// 默认不生效）。
pub fn arm_commit_after_durable(db_path: &Path) -> Arc<CommitWindowGate> {
    arm(&AFTER_DURABLE_ARMED, db_path)
}

/// 消费持久后窗（一次消费；未布防时立即返回）。
pub(crate) async fn pause_after_durable(wal_path: &Path) {
    pause(&AFTER_DURABLE_ARMED, wal_path).await;
}
