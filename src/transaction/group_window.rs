//! change ms60-cross-file-commit Iteration 001 / Cycle 000（T7）：组协议的
//! 两枚受控暂停点（测试支撑）——`executor::ddl_commit_window` 验收先例形态：
//! 按主库 db 路径布防、一次消费、默认不生效、不携带运行身份（无 run-id /
//! 指纹 / revision——只是放行信号与一个可观察布尔锚点）。
//!
//! - **准备窗**（组准备持久后 / 决议前）：S2 窗二的决议前取消在此丢弃提交
//!   future；窗三在此布防参与者失败注入（准备已持久、唯一后续成员写就是其
//!   `CommitTxn`——无竞态）。
//! - **决议窗**（决议持久后 / 参与者提交前）：分离段已派出——丢弃提交
//!   future 不影响参与者提交（S5 决议后丢弃的定位点）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

/// 暂停点句柄——测试用它观察「窗口已被到达」并放行。
pub struct GroupWindowGate {
    /// 协议流是否已停在窗口内（可观察锚点）。
    reached: AtomicBool,
    /// 放行信号。`notify_one` 在无等待者时保留一个许可 ⇒ 放行先于到达也不
    /// 会把协议流永久卡在窗口里。
    release: Notify,
}

impl GroupWindowGate {
    /// 协议流是否已停在窗口内。
    pub fn reached(&self) -> bool {
        self.reached.load(Ordering::SeqCst)
    }

    /// 放行停在窗口内的协议流。
    pub fn release(&self) {
        self.release.notify_one();
    }

    async fn park(&self) {
        self.reached.store(true, Ordering::SeqCst);
        self.release.notified().await;
    }
}

type ArmedMap = Mutex<Option<HashMap<PathBuf, Arc<GroupWindowGate>>>>;

static PREPARE_ARMED: ArmedMap = Mutex::new(None);
static DECISION_ARMED: ArmedMap = Mutex::new(None);

fn arm(map: &ArmedMap, path: &Path) -> Arc<GroupWindowGate> {
    let gate = Arc::new(GroupWindowGate {
        reached: AtomicBool::new(false),
        release: Notify::new(),
    });
    let mut guard = map.lock().unwrap();
    guard
        .get_or_insert_with(HashMap::new)
        .insert(path.to_path_buf(), gate.clone());
    gate
}

async fn pause(map: &ArmedMap, path: &Path) {
    let gate = {
        let mut guard = map.lock().unwrap();
        match guard.as_mut() {
            Some(armed) => armed.remove(path),
            None => None,
        }
    };
    if let Some(gate) = gate {
        gate.park().await;
    }
}

/// 布防「组准备持久后 / 决议前」窗口（主库路径限定 + 一次消费 + 默认不生效）。
pub fn arm_group_prepare_window(primary_db_path: &Path) -> Arc<GroupWindowGate> {
    arm(&PREPARE_ARMED, primary_db_path)
}

/// 消费准备窗（一次消费；未布防时立即返回）。
pub(crate) async fn pause_after_group_prepare(primary_db_path: &Path) {
    pause(&PREPARE_ARMED, primary_db_path).await;
}

/// 布防「决议持久后 / 参与者提交前」窗口（主库路径限定 + 一次消费 + 默认不
/// 生效）。
pub fn arm_group_decision_window(primary_db_path: &Path) -> Arc<GroupWindowGate> {
    arm(&DECISION_ARMED, primary_db_path)
}

/// 消费决议窗（一次消费；未布防时立即返回）。
pub(crate) async fn pause_after_group_decision(primary_db_path: &Path) {
    pause(&DECISION_ARMED, primary_db_path).await;
}
