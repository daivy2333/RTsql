//! Window executor（MS64 Iteration 000 — 排名窗口函数；001 — 聚合默认帧与
//! LAG/LEAD 偏移；002 — 聚合 ROWS 显式帧）。
//!
//! 语义：`next()` 首拉物化全部输入行 → 按分区键求值分桶（NULL 归并单组）→
//! 桶内按排序键稳定排序（Rust `sort_by` 稳定 + 输入序 tie-break；peer 组 =
//! 排序键元组相等）→ 计算 [`WindowFuncSpec`] 结果 → 按输入行序产出
//! `input_row ++ window_values`。分区/排序仅内部计算用：行序 = 输入行序、
//! 行集基数不变（每输入行恰一行输出）。
//!
//! 函数族求值：
//! - 排名族：peer 组跟踪（000 语义不变）。
//! - 聚合族：缺省帧与显式 RANGE 默认帧单趟累加——无 ORDER BY = 整分区一个
//!   帧；有 ORDER BY = `RANGE UNBOUNDED PRECEDING AND CURRENT ROW`，帧尾 =
//!   当前 peer 组末行，同 peer 组各行共享帧值（每分区每函数一个
//!   [`AggregateState`]，语句内生命周期）。显式 ROWS 帧（002）逐行按位置
//!   符号算术取帧行区间，帧行集上重建 [`AggregateState`]（design D3
//!   O(n·k)；空帧 = 空集语义，不退化为单行帧）。
//! - 偏移族：分区内排序序列按位置索引（无 ORDER BY 该序列即输入行序）；
//!   LAG 取 `pos - offset`、LEAD 取 `pos + offset`，越界在当前输入行求值
//!   `default_expr`（缺省 NULL）。
//!
//! 预算计费（design D10）：物化输入行逐行 `row_bytes` 入账；新分区键入账键
//! 字节；输出构建时窗口结果列按 `value_bytes` 入账；`limit == 0` 时
//! `charge` 全部短路，零开销。超限 `QueryMemoryExceeded` → 语句整句失败。

use crate::executor::aggregate::{AggregateFunc, AggregateState};
use crate::executor::executor_trait::Executor;
use crate::executor::plan::{
    WindowFrameBoundSpec, WindowFrameSpec, WindowFuncKind, WindowFuncSpec,
};
use crate::executor::query_budget::{row_bytes, unlimited_budget, value_bytes, SharedBudget};
use crate::executor::result::ExecResult;
use crate::executor::{ExpressionRef, Value};
use crate::storage;
use async_trait::async_trait;
use std::cmp::Ordering;
use std::collections::hash_map::Entry;
use std::collections::HashMap;

/// Hash-based window executor for ranking/aggregate/offset window functions.
pub struct WindowExecutor {
    input: Box<dyn Executor + Send>,
    partition_exprs: Vec<ExpressionRef>,
    /// 排序键（表达式, asc），在输入形状行上求值。
    order_keys: Vec<(ExpressionRef, bool)>,
    functions: Vec<WindowFuncSpec>,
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
        functions: Vec<WindowFuncSpec>,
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

        // 逐桶稳定排序并按函数族计算。results[f][input_row_idx] = 该行该函数值。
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

            // 排名族（000 语义不变）：peer 组 = 排序键元组相等；无 ORDER BY
            // 整分区一个 peer 组。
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
                for (fi, spec) in self.functions.iter().enumerate() {
                    match spec.kind {
                        WindowFuncKind::RowNumber => {
                            results[fi][row_idx] = Value::Int((pos + 1) as i64);
                        }
                        WindowFuncKind::Rank => results[fi][row_idx] = Value::Int(rank as i64),
                        WindowFuncKind::DenseRank => {
                            results[fi][row_idx] = Value::Int(dense as i64);
                        }
                        _ => {}
                    }
                }
            }

            // 聚合族（001 默认帧）：单趟按稳定序累加，帧尾 = 当前 peer 组末行
            //（RANGE UNBOUNDED PRECEDING AND CURRENT ROW）；同 peer 组各行共享
            // 帧值。无 ORDER BY 时全桶一个 peer 组 = 整分区一个帧。缺省帧与
            // 显式 RANGE 默认帧同走本路径（002 帧三态）。
            let agg_slots: Vec<(usize, AggregateFunc)> = self
                .functions
                .iter()
                .enumerate()
                .filter(|(_, s)| {
                    matches!(
                        s.kind,
                        WindowFuncKind::CountStar
                            | WindowFuncKind::Count
                            | WindowFuncKind::Sum
                            | WindowFuncKind::Avg
                            | WindowFuncKind::Min
                            | WindowFuncKind::Max
                            | WindowFuncKind::GroupConcat
                    ) && !matches!(s.frame, WindowFrameSpec::Rows { .. })
                })
                .map(|(fi, s)| (fi, window_aggregate_func(s)))
                .collect();
            if !agg_slots.is_empty() {
                let mut states: Vec<AggregateState> = agg_slots
                    .iter()
                    .map(|(_, func)| AggregateState::new(func))
                    .collect();
                let mut group_start = 0;
                while group_start < sorted.len() {
                    let peer_key = &sort_vals[sorted[group_start]];
                    let mut group_end = group_start + 1;
                    while group_end < sorted.len() && &sort_vals[sorted[group_end]] == peer_key {
                        group_end += 1;
                    }
                    for &row_idx in &sorted[group_start..group_end] {
                        let row = &input_rows[row_idx];
                        for (state, (fi, _)) in states.iter_mut().zip(agg_slots.iter()) {
                            // COUNT(*) 无实参不消费行值（累计器忽略 value）。
                            let value = if self.functions[*fi].args.is_empty() {
                                Value::Null
                            } else {
                                evaluate(
                                    &self.functions[*fi].args[0],
                                    row,
                                    "window aggregate argument",
                                )?
                            };
                            state.update(&value);
                        }
                    }
                    for (state, (fi, _)) in states.iter().zip(agg_slots.iter()) {
                        let value = state.finalize();
                        for &row_idx in &sorted[group_start..group_end] {
                            results[*fi][row_idx] = value.clone();
                        }
                    }
                    group_start = group_end;
                }
            }

            // ROWS 显式帧（002）：逐行按位置符号算术取帧行区间，帧行集上重建
            // [`AggregateState`]（design D3 O(n·k)；瞬态分配，语句内生命周
            // 期）。空帧（start_off > end_off、end_off < 0 或 start_off 越过
            // 分区末行）= 空集语义——新建状态直接 finalize（COUNT → 0，
            // SUM/AVG/MIN/MAX/GROUP_CONCAT → NULL），不退化为单行帧；大 n
            // 经符号算术自然钳到分区端。
            let rows_slots: Vec<(
                usize,
                AggregateFunc,
                &WindowFrameBoundSpec,
                &WindowFrameBoundSpec,
            )> = self
                .functions
                .iter()
                .enumerate()
                .filter_map(|(fi, s)| match (&s.kind, &s.frame) {
                    (
                        WindowFuncKind::CountStar
                        | WindowFuncKind::Count
                        | WindowFuncKind::Sum
                        | WindowFuncKind::Avg
                        | WindowFuncKind::Min
                        | WindowFuncKind::Max
                        | WindowFuncKind::GroupConcat,
                        WindowFrameSpec::Rows { start, end },
                    ) => Some((fi, window_aggregate_func(s), start, end)),
                    _ => None,
                })
                .collect();
            if !rows_slots.is_empty() {
                let last_i = (sorted.len() - 1) as i64;
                for (pos, &row_idx) in sorted.iter().enumerate() {
                    for (fi, func, start, end) in &rows_slots {
                        let start_off = start.offset_at(pos);
                        let end_off = end.offset_at(pos);
                        let frame = if start_off > end_off || end_off < 0 || start_off > last_i {
                            None
                        } else {
                            Some(start_off.max(0) as usize..=end_off.min(last_i) as usize)
                        };
                        let mut state = AggregateState::new(func);
                        if let Some(range) = frame {
                            for &src_idx in &sorted[range] {
                                // COUNT(*) 无实参不消费行值（累计器忽略 value）。
                                let value = if self.functions[*fi].args.is_empty() {
                                    Value::Null
                                } else {
                                    evaluate(
                                        &self.functions[*fi].args[0],
                                        &input_rows[src_idx],
                                        "window aggregate argument",
                                    )?
                                };
                                state.update(&value);
                            }
                        }
                        results[*fi][row_idx] = state.finalize();
                    }
                }
            }

            // 偏移族（001）：分区内排序序列上的位置索引；无 ORDER BY 该序列
            // 即输入行序。越界在当前输入行求值 default_expr（缺省 NULL）。
            for (fi, spec) in self.functions.iter().enumerate() {
                if !matches!(spec.kind, WindowFuncKind::Lag | WindowFuncKind::Lead) {
                    continue;
                }
                let offset = spec.offset.unwrap_or(1) as usize;
                for (pos, &row_idx) in sorted.iter().enumerate() {
                    let target = match spec.kind {
                        WindowFuncKind::Lag => pos.checked_sub(offset),
                        WindowFuncKind::Lead => pos.checked_add(offset),
                        _ => unreachable!("offset family filtered above"),
                    };
                    let value = match target.and_then(|t| sorted.get(t)) {
                        Some(&target_idx) => evaluate(
                            &spec.args[0],
                            &input_rows[target_idx],
                            "window offset argument",
                        )?,
                        None => match &spec.default_expr {
                            Some(default) => {
                                evaluate(default, &input_rows[row_idx], "window offset default")?
                            }
                            None => Value::Null,
                        },
                    };
                    results[fi][row_idx] = value;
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

/// 窗口聚合项的累计器描述（占位列名——`AggregateFunc` 的列名只影响
/// `result_column_name`，窗口结果列名走显示名通道，与执行器累计无交集）。
fn window_aggregate_func(spec: &WindowFuncSpec) -> AggregateFunc {
    match spec.kind {
        WindowFuncKind::CountStar => AggregateFunc::CountStar,
        WindowFuncKind::Count => AggregateFunc::Count("window".into()),
        WindowFuncKind::Sum => AggregateFunc::Sum("window".into()),
        WindowFuncKind::Avg => AggregateFunc::Avg("window".into()),
        WindowFuncKind::Min => AggregateFunc::Min("window".into()),
        WindowFuncKind::Max => AggregateFunc::Max("window".into()),
        WindowFuncKind::GroupConcat => AggregateFunc::GroupConcat {
            col: "window".into(),
            separator: None,
        },
        _ => unreachable!("aggregate kind filtered by caller"),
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
    use crate::executor::{ColumnExpression, ConstantExpression};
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

    /// 无参函数项（排名族）。
    fn spec(kind: WindowFuncKind) -> WindowFuncSpec {
        WindowFuncSpec {
            kind,
            args: Vec::new(),
            offset: None,
            default_expr: None,
            frame: WindowFrameSpec::Default,
        }
    }

    /// 单实参函数项（聚合族 / 偏移族 value）。
    fn spec_arg(kind: WindowFuncKind, arg: ExpressionRef) -> WindowFuncSpec {
        WindowFuncSpec {
            kind,
            args: vec![arg],
            offset: None,
            default_expr: None,
            frame: WindowFrameSpec::Default,
        }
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
                spec(WindowFuncKind::Rank),
                spec(WindowFuncKind::DenseRank),
                spec(WindowFuncKind::RowNumber),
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
            vec![spec(WindowFuncKind::RowNumber)],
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
            vec![spec(WindowFuncKind::Rank), spec(WindowFuncKind::RowNumber)],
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
            vec![spec(WindowFuncKind::RowNumber)],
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
            vec![spec(WindowFuncKind::RowNumber)],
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

    // ==========================================================================
    // MS64 Iteration 001：聚合默认帧与偏移族
    // ==========================================================================

    /// 聚合默认帧（有 ORDER BY）：SUM 帧尾 = peer 组末行——v = 10,20,20,30
    /// → 10,50,50,80（peer 组 {20,20} 共享帧值）。
    #[tokio::test]
    async fn aggregate_frames_share_peer_group_values() {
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
                spec(WindowFuncKind::CountStar),
                spec_arg(WindowFuncKind::Sum, col("v", 0)),
            ],
            vec!["v".to_string(), "count".to_string(), "sum".to_string()],
        );
        let rows = drain(&mut exec).await;
        assert_eq!(
            rows,
            vec![
                vec![Value::Int(10), Value::Int(1), Value::Int(10)],
                vec![Value::Int(20), Value::Int(3), Value::Int(50)],
                vec![Value::Int(20), Value::Int(3), Value::Int(50)],
                vec![Value::Int(30), Value::Int(4), Value::Int(80)],
            ],
            "聚合默认帧累计含 peer 组（帧尾 = 组末行，组内共享帧值）"
        );
    }

    /// 聚合默认帧（无 ORDER BY）：整分区一个帧——SUM 全分区同值；全 NULL
    /// 实参帧 SUM → NULL（AggregateState 空集语义）。
    #[tokio::test]
    async fn aggregate_without_order_by_covers_whole_partition() {
        let input = Box::new(VecExecutor {
            rows: vec![vec![Value::Null], vec![Value::Int(5)], vec![Value::Int(7)]],
            idx: 0,
        });
        let mut exec = WindowExecutor::new(
            input,
            Vec::new(),
            Vec::new(),
            vec![
                spec(WindowFuncKind::CountStar),
                spec_arg(WindowFuncKind::Count, col("v", 0)),
                spec_arg(WindowFuncKind::Sum, col("v", 0)),
                spec_arg(WindowFuncKind::GroupConcat, col("v", 0)),
            ],
            vec![
                "v".to_string(),
                "count_star".to_string(),
                "count".to_string(),
                "sum".to_string(),
                "group_concat".to_string(),
            ],
        );
        let rows = drain(&mut exec).await;
        assert_eq!(
            rows,
            vec![
                vec![
                    Value::Null,
                    Value::Int(3),
                    Value::Int(2),
                    Value::Int(12),
                    Value::String("5,7".to_string()),
                ],
                vec![
                    Value::Int(5),
                    Value::Int(3),
                    Value::Int(2),
                    Value::Int(12),
                    Value::String("5,7".to_string()),
                ],
                vec![
                    Value::Int(7),
                    Value::Int(3),
                    Value::Int(2),
                    Value::Int(12),
                    Value::String("5,7".to_string()),
                ],
            ],
            "无 ORDER BY 整分区同帧值；COUNT 跳过 NULL、SUM 忽略 NULL"
        );
    }

    /// 偏移族：排序序列位置索引——LAG(v,1,0) → 0,10,20；LEAD(v) 缺省 NULL；
    /// offset 0 = 当前行；越界 default 在当前输入行求值。
    #[tokio::test]
    async fn lag_lead_positional_with_default() {
        let input = Box::new(VecExecutor {
            rows: vec![
                vec![Value::Int(10)],
                vec![Value::Int(20)],
                vec![Value::Int(30)],
            ],
            idx: 0,
        });
        let order = vec![(col("v", 0), true)];
        let zero_default = || -> ExpressionRef {
            Arc::new(ConstantExpression {
                value: Value::Int(0),
            })
        };
        let lag = WindowFuncSpec {
            kind: WindowFuncKind::Lag,
            args: vec![col("v", 0)],
            offset: Some(1),
            default_expr: Some(zero_default()),
            frame: WindowFrameSpec::Default,
        };
        let lag0 = WindowFuncSpec {
            kind: WindowFuncKind::Lag,
            args: vec![col("v", 0)],
            offset: Some(0),
            default_expr: None,
            frame: WindowFrameSpec::Default,
        };
        let lead = WindowFuncSpec {
            kind: WindowFuncKind::Lead,
            args: vec![col("v", 0)],
            offset: None,
            default_expr: None,
            frame: WindowFrameSpec::Default,
        };
        let mut exec = WindowExecutor::new(
            input,
            Vec::new(),
            order,
            vec![lag, lag0, lead],
            vec![
                "v".to_string(),
                "lag".to_string(),
                "lag0".to_string(),
                "lead".to_string(),
            ],
        );
        let rows = drain(&mut exec).await;
        assert_eq!(
            rows,
            vec![
                vec![
                    Value::Int(10),
                    Value::Int(0),
                    Value::Int(10),
                    Value::Int(20)
                ],
                vec![
                    Value::Int(20),
                    Value::Int(10),
                    Value::Int(20),
                    Value::Int(30)
                ],
                vec![Value::Int(30), Value::Int(20), Value::Int(30), Value::Null],
            ],
            "LAG offset/default、offset 0 当前行、LEAD 越界缺省 NULL"
        );
    }

    /// ROWS 显式帧（002）：逐行重建——滑窗 SUM 1 PRECEDING..CURRENT ROW；
    /// 空帧（2 PRECEDING AND 1 PRECEDING 首行）空集语义（COUNT(*) 0）；
    /// 显式 RANGE 默认帧与缺省帧同路径（peer 组累计共享帧值）。
    #[tokio::test]
    async fn rows_frame_per_row_rebuild_with_empty_frame() {
        let input = Box::new(VecExecutor {
            rows: vec![
                vec![Value::Int(10)],
                vec![Value::Int(20)],
                vec![Value::Int(30)],
                vec![Value::Int(30)],
            ],
            idx: 0,
        });
        let order = vec![(col("v", 0), true)];
        let sliding = WindowFuncSpec {
            kind: WindowFuncKind::Sum,
            args: vec![col("v", 0)],
            offset: None,
            default_expr: None,
            frame: WindowFrameSpec::Rows {
                start: WindowFrameBoundSpec::Preceding(1),
                end: WindowFrameBoundSpec::CurrentRow,
            },
        };
        let empty_first = WindowFuncSpec {
            kind: WindowFuncKind::CountStar,
            args: Vec::new(),
            offset: None,
            default_expr: None,
            frame: WindowFrameSpec::Rows {
                start: WindowFrameBoundSpec::Preceding(2),
                end: WindowFrameBoundSpec::Preceding(1),
            },
        };
        let range_default = WindowFuncSpec {
            kind: WindowFuncKind::CountStar,
            args: Vec::new(),
            offset: None,
            default_expr: None,
            frame: WindowFrameSpec::RangeDefault,
        };
        let mut exec = WindowExecutor::new(
            input,
            Vec::new(),
            order,
            vec![sliding, empty_first, range_default],
            vec![
                "v".to_string(),
                "sum".to_string(),
                "cnt_prev".to_string(),
                "cnt_range".to_string(),
            ],
        );
        let rows = drain(&mut exec).await;
        assert_eq!(
            rows,
            vec![
                vec![Value::Int(10), Value::Int(10), Value::Int(0), Value::Int(1)],
                vec![Value::Int(20), Value::Int(30), Value::Int(1), Value::Int(2)],
                vec![Value::Int(30), Value::Int(50), Value::Int(2), Value::Int(4)],
                vec![Value::Int(30), Value::Int(60), Value::Int(2), Value::Int(4)],
            ],
            "ROWS 逐行重建、空帧空集（COUNT(*) 0）、显式 RANGE 默认帧同路径"
        );
    }
}
