//! Window executor（MS64 Iteration 000 — 排名窗口函数）。
//!
//! 语义：`next()` 首拉物化全部输入行 → 按分区键求值分桶（NULL 归并单组）→
//! 桶内按排序键稳定排序（Rust `sort_by` 稳定 + 输入序 tie-break；peer 组 =
//! 排序键元组相等）→ 计算 [`WindowFuncKind`] 结果 → 按输入行序产出
//! `input_row ++ window_values`。分区/排序仅内部计算用：行序 = 输入行序、
//! 行集基数不变（每输入行恰一行输出）。
//!
//! 预算计费（design D10）：物化输入行逐行 `row_bytes` 入账；新分区键入账键
//! 字节；输出构建时窗口结果列按 `value_bytes` 入账；`limit == 0` 时
//! `charge` 全部短路，零开销。超限 `QueryMemoryExceeded` → 语句整句失败。

use crate::executor::executor_trait::Executor;
use crate::executor::plan::WindowFuncKind;
use crate::executor::query_budget::{row_bytes, unlimited_budget, value_bytes, SharedBudget};
use crate::executor::result::ExecResult;
use crate::executor::{ExpressionRef, Value};
use crate::storage;
use async_trait::async_trait;
use std::cmp::Ordering;
use std::collections::hash_map::Entry;
use std::collections::HashMap;

/// Hash-based window executor for ranking window functions.
pub struct WindowExecutor {
    input: Box<dyn Executor + Send>,
    partition_exprs: Vec<ExpressionRef>,
    /// 排序键（表达式, asc），在输入形状行上求值。
    order_keys: Vec<(ExpressionRef, bool)>,
    functions: Vec<WindowFuncKind>,
    /// 输入形状列名 ++ 窗口内部名（与输出行布局对齐；显示不解析）。
    #[allow(dead_code)]
    output_columns: Vec<String>,
    /// 物化输出行（输入行序），首次 `next` 前构建。
    output_rows: Option<Vec<Vec<Value>>>,
    output_index: usize,
    /// MS64（design D10）：语句级查询内存预算——输入物化行、新分区键与窗口
    /// 结果列入账。
    budget: SharedBudget,
}

impl WindowExecutor {
    pub fn new(
        input: Box<dyn Executor + Send>,
        partition_exprs: Vec<ExpressionRef>,
        order_keys: Vec<(ExpressionRef, bool)>,
        functions: Vec<WindowFuncKind>,
        output_columns: Vec<String>,
    ) -> Self {
        Self {
            input,
            partition_exprs,
            order_keys,
            functions,
            output_columns,
            output_rows: None,
            output_index: 0,
            budget: unlimited_budget(),
        }
    }

    /// 注入语句级预算（pipeline 构造臂）。
    pub(crate) fn with_budget(mut self, budget: SharedBudget) -> Self {
        self.budget = budget;
        self
    }

    /// 消费全部输入行并构建输出行（输入行序）。
    async fn consume_input(&mut self) -> storage::Result<()> {
        let budget = self.budget.clone();
        let mut input_rows: Vec<Vec<Value>> = Vec::new();
        loop {
            match self.input.next().await? {
                Some(ExecResult::Row(row)) => {
                    budget.charge(row_bytes(&row))?;
                    input_rows.push(row);
                }
                Some(_) => {} // Skip non-row results
                None => break,
            }
        }
        if input_rows.is_empty() {
            // 空输入 → 0 行（不产生幽灵行）。
            self.output_rows = Some(Vec::new());
            return Ok(());
        }

        // 分区键与排序键逐行求值；分区键进桶（新键入账键字节，既有键无键计费
        // ——与 AggregateExecutor 分组键同款）。
        let mut buckets: HashMap<Vec<Value>, Vec<usize>> = HashMap::new();
        let mut sort_vals: Vec<Vec<Value>> = Vec::with_capacity(input_rows.len());
        for (idx, row) in input_rows.iter().enumerate() {
            let mut key = Vec::with_capacity(self.partition_exprs.len());
            for expr in &self.partition_exprs {
                key.push(evaluate(expr, row, "window partition key")?);
            }
            let mut sort = Vec::with_capacity(self.order_keys.len());
            for (expr, _) in &self.order_keys {
                sort.push(evaluate(expr, row, "window order key")?);
            }
            sort_vals.push(sort);
            match buckets.entry(key) {
                Entry::Vacant(vacant) => {
                    budget.charge(row_bytes(vacant.key()))?;
                    vacant.insert(vec![idx]);
                }
                Entry::Occupied(mut occupied) => occupied.get_mut().push(idx),
            }
        }

        // 逐桶稳定排序并计算排名。results[f][input_row_idx] = 该行该函数值。
        let width = input_rows.len();
        let mut results: Vec<Vec<Value>> = vec![vec![Value::Null; width]; self.functions.len()];
        for indices in buckets.values() {
            // Rust `sort_by` 稳定：相等元素保持原序 = 输入序 tie-break。
            let mut sorted = indices.clone();
            sorted.sort_by(|&a, &b| {
                for (k, (_, asc)) in self.order_keys.iter().enumerate() {
                    let ord = super::sort::compare_values(&sort_vals[a][k], &sort_vals[b][k]);
                    let ord = if *asc { ord } else { ord.reverse() };
                    if ord != Ordering::Equal {
                        return ord;
                    }
                }
                Ordering::Equal
            });
            // peer 组 = 排序键元组相等；无 ORDER BY 整分区一个 peer 组。
            let mut prev_key: Option<&Vec<Value>> = None;
            let mut rank = 0usize;
            let mut dense = 0usize;
            for (pos, &row_idx) in sorted.iter().enumerate() {
                let key = &sort_vals[row_idx];
                let new_peer = prev_key.map_or(true, |p| p != key);
                if new_peer {
                    rank = pos + 1;
                    dense += 1;
                    prev_key = Some(key);
                }
                for (func, slot) in self.functions.iter().zip(results.iter_mut()) {
                    slot[row_idx] = match func {
                        WindowFuncKind::RowNumber => Value::Int((pos + 1) as i64),
                        WindowFuncKind::Rank => Value::Int(rank as i64),
                        WindowFuncKind::DenseRank => Value::Int(dense as i64),
                    };
                }
            }
        }

        // 输出构建：按输入行序拼接窗口结果列，逐值 `value_bytes` 入账。
        let mut rows = Vec::with_capacity(width);
        for (idx, mut row) in input_rows.into_iter().enumerate() {
            for slot in &results {
                let value = slot[idx].clone();
                budget.charge(value_bytes(&value))?;
                row.push(value);
            }
            rows.push(row);
        }
        self.output_rows = Some(rows);
        Ok(())
    }
}

/// 输入形状行上的键表达式求值（求值失败点名通道，分组键求值同款句式）。
fn evaluate(
    expr: &ExpressionRef,
    row: &[Value],
    label: &str,
) -> Result<Value, storage::StorageError> {
    expr.evaluate(row).map_err(|e| {
        storage::StorageError::ExecutionError(format!("{label} evaluation error: {e}"))
    })
}

#[async_trait]
impl Executor for WindowExecutor {
    async fn next(&mut self) -> storage::Result<Option<ExecResult>> {
        if self.output_rows.is_none() {
            self.consume_input().await?;
        }
        match &self.output_rows {
            Some(rows) => {
                if self.output_index < rows.len() {
                    let row = rows[self.output_index].clone();
                    self.output_index += 1;
                    Ok(Some(ExecResult::Row(row)))
                } else {
                    Ok(None)
                }
            }
            None => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::ColumnExpression;
    use std::sync::Arc;

    /// 直构行输入执行器（单测现场，无存储依赖）。
    struct VecExecutor {
        rows: Vec<Vec<Value>>,
        idx: usize,
    }

    #[async_trait::async_trait]
    impl Executor for VecExecutor {
        async fn next(&mut self) -> storage::Result<Option<ExecResult>> {
            if self.idx < self.rows.len() {
                let row = self.rows[self.idx].clone();
                self.idx += 1;
                Ok(Some(ExecResult::Row(row)))
            } else {
                Ok(None)
            }
        }
    }

    fn col(name: &str, idx: usize) -> ExpressionRef {
        Arc::new(ColumnExpression {
            column_name: name.to_string(),
            column_index: idx,
        })
    }

    async fn drain(exec: &mut WindowExecutor) -> Vec<Vec<Value>> {
        let mut out = Vec::new();
        while let Some(ExecResult::Row(row)) = exec.next().await.unwrap() {
            out.push(row);
        }
        out
    }

    /// 排名 peer 语义：v = 10,20,20,30 → RANK 1,2,2,4（跳跃）、DENSE_RANK
    /// 1,2,2,3（无跳跃）、ROW_NUMBER 1..4（连续）。每输入行恰一行输出。
    #[tokio::test]
    async fn rank_and_dense_rank_peers() {
        let input = Box::new(VecExecutor {
            rows: vec![
                vec![Value::Int(10)],
                vec![Value::Int(20)],
                vec![Value::Int(20)],
                vec![Value::Int(30)],
            ],
            idx: 0,
        });
        let order = vec![(col("v", 0), true)];
        let mut exec = WindowExecutor::new(
            input,
            Vec::new(),
            order,
            vec![
                WindowFuncKind::Rank,
                WindowFuncKind::DenseRank,
                WindowFuncKind::RowNumber,
            ],
            vec![
                "v".to_string(),
                "rank".to_string(),
                "dense_rank".to_string(),
                "row_number".to_string(),
            ],
        );
        let rows = drain(&mut exec).await;
        assert_eq!(
            rows,
            vec![
                vec![Value::Int(10), Value::Int(1), Value::Int(1), Value::Int(1)],
                vec![Value::Int(20), Value::Int(2), Value::Int(2), Value::Int(2)],
                vec![Value::Int(20), Value::Int(2), Value::Int(2), Value::Int(3)],
                vec![Value::Int(30), Value::Int(4), Value::Int(3), Value::Int(4)],
            ],
            "RANK 跳跃 / DENSE_RANK 无跳跃 / ROW_NUMBER 连续"
        );
    }

    /// 分区隔离与输出行序：分区键不相同时名次各自从 1 起；输出行序 = 输入
    /// 行序（分区/排序仅内部计算用）。
    #[tokio::test]
    async fn partitions_rank_independently_and_keep_input_order() {
        // 行 = (g, v)：输入序 (1,30) (2,20) (1,10) (2,40)。
        let input = Box::new(VecExecutor {
            rows: vec![
                vec![Value::Int(1), Value::Int(30)],
                vec![Value::Int(2), Value::Int(20)],
                vec![Value::Int(1), Value::Int(10)],
                vec![Value::Int(2), Value::Int(40)],
            ],
            idx: 0,
        });
        let parts = vec![col("g", 0)];
        let order = vec![(col("v", 1), true)];
        let mut exec = WindowExecutor::new(
            input,
            parts,
            order,
            vec![WindowFuncKind::RowNumber],
            vec!["g".to_string(), "v".to_string(), "row_number".to_string()],
        );
        let rows = drain(&mut exec).await;
        assert_eq!(
            rows,
            vec![
                vec![Value::Int(1), Value::Int(30), Value::Int(2)],
                vec![Value::Int(2), Value::Int(20), Value::Int(1)],
                vec![Value::Int(1), Value::Int(10), Value::Int(1)],
                vec![Value::Int(2), Value::Int(40), Value::Int(2)],
            ],
            "分区内名次独立、输出行序 = 输入行序"
        );
    }

    /// 无 ORDER BY：整分区一个 peer 组——RANK/DENSE_RANK 全 1，ROW_NUMBER
    /// 按输入序 1..=n。
    #[tokio::test]
    async fn no_order_by_makes_whole_partition_one_peer_group() {
        let input = Box::new(VecExecutor {
            rows: vec![
                vec![Value::Int(3)],
                vec![Value::Int(1)],
                vec![Value::Int(2)],
            ],
            idx: 0,
        });
        let mut exec = WindowExecutor::new(
            input,
            Vec::new(),
            Vec::new(),
            vec![WindowFuncKind::Rank, WindowFuncKind::RowNumber],
            vec![
                "v".to_string(),
                "rank".to_string(),
                "row_number".to_string(),
            ],
        );
        let rows = drain(&mut exec).await;
        assert_eq!(
            rows,
            vec![
                vec![Value::Int(3), Value::Int(1), Value::Int(1)],
                vec![Value::Int(1), Value::Int(1), Value::Int(2)],
                vec![Value::Int(2), Value::Int(1), Value::Int(3)],
            ],
            "无 ORDER BY 全 peer：RANK 全 1，ROW_NUMBER 输入序编号"
        );
    }

    /// 空输入 → 0 行。
    #[tokio::test]
    async fn empty_input_yields_zero_rows() {
        let input = Box::new(VecExecutor {
            rows: Vec::new(),
            idx: 0,
        });
        let mut exec = WindowExecutor::new(
            input,
            Vec::new(),
            Vec::new(),
            vec![WindowFuncKind::RowNumber],
            vec!["row_number".to_string()],
        );
        assert!(drain(&mut exec).await.is_empty(), "空输入必须 0 行");
    }

    /// 预算：小上限下输入物化入账超限 → QueryMemoryExceeded 整句失败。
    #[tokio::test]
    async fn budget_limit_fails_the_statement() {
        let input = Box::new(VecExecutor {
            rows: vec![vec![Value::Int(1)], vec![Value::Int(2)]],
            idx: 0,
        });
        let mut exec = WindowExecutor::new(
            input,
            Vec::new(),
            Vec::new(),
            vec![WindowFuncKind::RowNumber],
            vec!["row_number".to_string()],
        )
        .with_budget(std::sync::Arc::new(
            crate::executor::query_budget::QueryBudget::new(16),
        ));
        let mut rows = Vec::new();
        let err = loop {
            match exec.next().await {
                Ok(Some(ExecResult::Row(row))) => rows.push(row),
                Ok(Some(_)) => continue, // 非 Row 结果不消费（单测现场不产生）
                Ok(None) => break None,
                Err(e) => break Some(e),
            }
        };
        assert!(
            matches!(err, Some(storage::StorageError::QueryMemoryExceeded { .. })),
            "2 行 × 32B > 16B 上限必须超限，实际: {err:?}（已产出 {rows:?}）"
        );
    }
}
