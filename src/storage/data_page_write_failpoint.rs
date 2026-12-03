//! 第 N 次数据页写失败的受控注入点（change fix-batch-call-arg-and-drop-rewrite，
//! Iteration 001 / T3，R3）。
//!
//! [`crate::storage::IoFailPoint::DataWrite`] 一次性槽只能在**第一次**数据页
//! 写之前失败；DROP COLUMN 目录发布重跑的确定性复现需要「前 N−1 次写入照常
//! 落盘、第 N 次写入在系统调用前失败」的按写序注入。本模块按**库文件路径**
//! 布防一个阈值 N：消费点每做一次数据页写入尝试计 1（`FileStorage::write_page`
//! 一次调用计 1，`write_page_run` 一次调用计 1——run 失败时整段失败，脏位按
//! 既有 `flush_claimed` 段纪律交还），第 N 次尝试在 `spawn_blocking` 系统调用
//! 之前返回失败并**自清除**该布防。
//!
//! 纪律与 `free_page_rebuild` / `add_column_count_flush_window` 先例同型：
//! 路径限定（并行测试二进制互不窃取注入）、一次消费、默认不生效（未布防时
//! 行为与本模块不存在完全一致）。句柄/布防只携带路径与阈值，不携带任何运行
//! 身份（无 hash/指纹/revision/run-id/时间戳）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// 已布防的写序阈值，按库文件路径索引——`u32` = 该路径下一次失败前还需放行
/// 的写入尝试次数（含到达阈值的那次）。
static ARMED: Mutex<Option<HashMap<PathBuf, u32>>> = Mutex::new(None);

/// 为 `path` 的数据库布防「第 `nth` 次数据页写失败」（R3；测试支持钩子）。
///
/// 同路径重复布防覆盖旧阈值。`nth` 为 0 没有意义（不存在第 0 次写入），
/// 视为下一次写入即失败的同义臂——与 `nth = 1` 等价。
pub fn arm_data_page_write_failpoint(path: &Path, nth: u32) {
    let mut guard = ARMED.lock().unwrap();
    guard
        .get_or_insert_with(HashMap::new)
        .insert(path.to_path_buf(), nth.max(1));
}

/// 消费该路径布防的写序注入：每次数据页写入尝试调用一次。返回是否这次尝试
/// 应当失败——第 N 次调用返回 true 并自清除布防；之前的调用放行（false），
/// 未布防/已消费/其他路径恒 false。
pub(crate) fn consume_data_page_write_failpoint(path: &Path) -> bool {
    let mut guard = ARMED.lock().unwrap();
    let Some(armed) = guard.as_mut() else {
        return false;
    };
    let Some(remaining) = armed.get_mut(path) else {
        return false;
    };
    *remaining -= 1;
    if *remaining == 0 {
        // 一次消费：第 N 次尝试即布防终点，条目自清除。
        armed.remove(path);
        true
    } else {
        false
    }
}

/// 布防注入失败的固定错误标记（消费点以此为消息构造 `StorageError::Io`）。
pub(crate) const INJECTED_DATA_PAGE_WRITE_MARKER: &str = "injected io failure";

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    /// 形态 1——默认不生效：未布防路径的任意多次写入尝试恒放行。
    #[test]
    fn unarmed_path_never_fails() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("unarmed.db");
        for _ in 0..5 {
            assert!(
                !consume_data_page_write_failpoint(&path),
                "an unarmed path must let every write attempt through"
            );
        }
    }

    /// 形态 2——路径限定：布防路径 A 不影响路径 B 的写入尝试。
    #[test]
    fn arming_is_scoped_to_the_armed_path() {
        let dir = tempdir().unwrap();
        let armed = dir.path().join("armed.db");
        let other = dir.path().join("other.db");
        arm_data_page_write_failpoint(&armed, 1);
        assert!(
            !consume_data_page_write_failpoint(&other),
            "a different path must not consume another path's arming"
        );
        assert!(
            consume_data_page_write_failpoint(&armed),
            "the armed path must consume its own arming"
        );
    }

    /// 形态 3——N−1 次放行 + 第 N 次失败：N = 3 时前两次写入放行、第三次
    /// 写入失败。
    #[test]
    fn first_n_minus_one_attempts_pass_then_nth_fails() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("nth.db");
        arm_data_page_write_failpoint(&path, 3);
        assert!(
            !consume_data_page_write_failpoint(&path),
            "write attempt 1 of 3 must pass"
        );
        assert!(
            !consume_data_page_write_failpoint(&path),
            "write attempt 2 of 3 must pass"
        );
        assert!(
            consume_data_page_write_failpoint(&path),
            "write attempt 3 of 3 must fail"
        );
    }

    /// 形态 4——一次自清除：第 N 次失败消费布防后，后续写入尝试恒放行。
    #[test]
    fn arming_self_clears_after_the_nth_failure() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("once.db");
        arm_data_page_write_failpoint(&path, 2);
        assert!(!consume_data_page_write_failpoint(&path));
        assert!(
            consume_data_page_write_failpoint(&path),
            "write attempt 2 of 2 must fail"
        );
        for _ in 0..3 {
            assert!(
                !consume_data_page_write_failpoint(&path),
                "after the nth failure the arming must be gone"
            );
        }
    }
}
