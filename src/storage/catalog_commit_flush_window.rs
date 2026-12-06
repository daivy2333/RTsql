//! MS65 Iter004（T17/D20）：目录提交点两相刷盘「两相之间」的受控暂停点
//! （测试支撑）。
//!
//! 变长目录更新的中途崩溃窗口只存在于 [`Catalog::flush_commit_point`] 的
//! 两相之间：相 1（其余脏页写穿）返回之后、相 2（提交序列写穿）开始之前。
//! 窗口在真实执行里不可观察，因此本模块提供一处**一次消费 + 默认不生效**
//! 的注入点：布防后，下一次提交点两相刷盘在两相之间停住，直到测试放行或
//! 语句 future 被丢弃（丢弃即崩溃语义——相 2 不再执行）。
//!
//! 与三先例（`executor::ddl_commit_window` / `add_column_count_flush_window`
//! / `data_page_write_failpoint`）的差别：`Catalog` 结构不持库路径（仅
//! buffer_pool + storage + roots + lock），`flush_commit_point` 无路径可达
//! ——布防键退化为**全局单槽门**。一次消费 + 默认不生效不变；M19 串行测试
//! 纪律（`--test-threads=1`）下单槽消费无抢占，不为测试支撑扩 Catalog 结构
//! 字段。句柄只有放行信号和可观察锚点，不携带运行身份（无 hash / 指纹 /
//! revision / run-id / 时间戳）。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

/// 已布防的暂停点（全局单槽——`Catalog` 不持库路径，路径限定不可达）。
static ARMED: Mutex<Option<Arc<CatalogCommitFlushGate>>> = Mutex::new(None);

/// 两相之间暂停点的句柄——测试用它观察语句是否已停住，并放行后续刷盘。
///
/// 句柄只有放行信号和可观察锚点，不携带运行身份。
pub struct CatalogCommitFlushGate {
    reached: AtomicBool,
    release: Notify,
}

impl CatalogCommitFlushGate {
    /// 语句是否已停在两相之间。
    pub fn reached(&self) -> bool {
        self.reached.load(Ordering::SeqCst)
    }

    /// 放行停在窗口内的语句。
    pub fn release(&self) {
        self.release.notify_one();
    }

    /// 停在窗口内直到被放行。`notify_one` 在无等待者时保留一个许可 ⇒ 放行
    /// 先于语句到达也不会把语句永久卡在窗口里。
    async fn park(&self) {
        self.reached.store(true, Ordering::SeqCst);
        self.release.notified().await;
    }
}

/// 布防一次暂停（全局单槽、一次消费、默认不生效）。
///
/// 返回的句柄供测试观察和放行。只有下一次提交点两相刷盘会消费它；布防本身
/// 不改变任何产品行为。
pub fn arm_catalog_commit_flush_window() -> Arc<CatalogCommitFlushGate> {
    let gate = Arc::new(CatalogCommitFlushGate {
        reached: AtomicBool::new(false),
        release: Notify::new(),
    });
    *ARMED.lock().unwrap() = Some(gate.clone());
    gate
}

/// 消费暂停点（一次消费）——有则停在两相之间直到被放行；无则立即返回
/// （默认零行为变化）。调用点 = `Catalog::flush_commit_point` 相 1 之后、
/// 相 2 之前。
pub(crate) async fn pause_at_catalog_commit_flush_window() {
    let gate = ARMED.lock().unwrap().take();
    if let Some(gate) = gate {
        gate.park().await;
    }
}
