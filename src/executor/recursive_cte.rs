//! Recursive CTE executor（MS67 Iteration 001，Task T6）
//!
//! `WITH RECURSIVE <名> AS (<锚点> UNION [ALL] <递归部分>)` 的执行算子：
//!
//! - 锚点执行一次并入账产出；空锚点 → 0 行、零次迭代。
//! - `UNION ALL`——每轮把步进计划树中本名 `RecurseRef` 原地替换为上轮增量
//!   行集（纯函数穷举替换）后经 `create_executor_from_plan` 重建步进执行器
//!   （`SubqueryEvalExecutor` 重建先例），增量非空则产出并入队，空即停；
//!   产出序 = 锚点行先、各轮增量按产出序。
//! - `UNION`——全局去重集 `HashSet<Vec<Value>>`（`Value` 的 `Eq`/`Hash`，
//!   NULL==NULL；行序 = 首现序，`SetOperationExecutor` 文档化行为同型），
//!   新行入集并入队，去重集无新行即不动点停止。
//! - 预算（D3/R3）：锚点行、各轮增量行经 drain 逐行入账（move 进结果持续
//!   有效）；UNION 幸存行补去重集副本入账、重复行出账（`SetOperationExecutor`
//!   入账形态同型）。超限 → `QueryMemoryExceeded`（53200）整句失败。
//!
//! M13：async 路径不持 `std::sync::Mutex` 跨 `.await`、闭包内无 `.await`。

use crate::database::Database;
use crate::executor::executor_trait::Executor;
use crate::executor::plan::PhysicalPlan;
use crate::executor::query_budget::{row_bytes, rows_bytes, unlimited_budget, SharedBudget};
use crate::executor::result::ExecResult;
use crate::executor::Value;
use crate::storage;
use crate::transaction::Snapshot;
use async_trait::async_trait;
use std::collections::HashSet;
use std::sync::Arc;

pub struct RecursiveCteExecutor {
    /// 递归 CTE 名（小写归一，`RecurseRef` 替换匹配键）
    name: String,
    /// `UNION ALL` = 按迭代增量产出；`UNION` = 全局去重集不动点停止
    all: bool,
    /// 锚点计划（执行一次）
    anchor: PhysicalPlan,
    /// 递归部分计划（每轮克隆后替换 `RecurseRef` 行集重建执行器）
    step: PhysicalPlan,
    /// 逐迭代重建步进执行器所持库（`SubqueryEvalExecutor` 同型）
    database: Arc<Database>,
    /// 语句快照逐轮重放
    snapshot: Option<Snapshot>,
    /// 跨库路由逐轮重放
    routed_tables: Arc<crate::pipeline::RoutedTables>,
    /// 语句事务（扫描可见性与锚点物化同语义）
    tx_id: Option<u64>,
    /// 求值完成的产出行集（首 `next()` 求值，其后逐行回放）
    rows: Vec<Vec<Value>>,
    /// `rows` 回游标
    index: usize,
    /// 是否已完成不动点求值
    evaluated: bool,
    /// MS32：语句级查询内存预算（pipeline 构造臂注入）
    budget: SharedBudget,
}

impl RecursiveCteExecutor {
    /// Create a new RecursiveCteExecutor
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        name: String,
        all: bool,
        anchor: PhysicalPlan,
        step: PhysicalPlan,
        database: Arc<Database>,
        snapshot: Option<Snapshot>,
        routed_tables: Arc<crate::pipeline::RoutedTables>,
        tx_id: Option<u64>,
    ) -> Self {
        Self {
            name,
            all,
            anchor,
            step,
            database,
            snapshot,
            routed_tables,
            tx_id,
            rows: Vec::new(),
            index: 0,
            evaluated: false,
            budget: unlimited_budget(),
        }
    }

    /// MS32：注入语句级预算（pipeline 构造臂）。
    pub(crate) fn with_budget(mut self, budget: SharedBudget) -> Self {
        self.budget = budget;
        self
    }

    /// 逐行 drain 输入流并按行入账（`SetOperationExecutor::drain` 同型）。
    async fn drain(
        executor: &mut Box<dyn Executor + Send>,
        budget: &SharedBudget,
    ) -> storage::Result<Vec<Vec<Value>>> {
        let mut rows = Vec::new();
        loop {
            match executor.next().await? {
                Some(ExecResult::Row(row)) => {
                    budget.charge(row_bytes(&row))?;
                    rows.push(row);
                }
                Some(_) => {} // skip non-row results
                None => break,
            }
        }
        Ok(rows)
    }

    /// 不动点求值（D3）：锚点一次 + 逐迭代重建步进执行器直至停止条件。
    async fn evaluate(&mut self) -> storage::Result<()> {
        let budget = self.budget.clone();

        // 锚点执行一次并入账（行 move 进结果，入账持续有效）。
        let mut anchor_executor = crate::pipeline::create_executor_from_plan(
            self.anchor.clone(),
            &self.database,
            self.tx_id,
            self.snapshot.clone(),
            &self.routed_tables,
            &budget,
        )
        .await?;
        let anchor_rows = Self::drain(&mut anchor_executor, &budget).await?;
        drop(anchor_executor);

        let mut results: Vec<Vec<Value>> = Vec::new();
        let mut seen: HashSet<Vec<Value>> = HashSet::new();
        let mut queue: Vec<Vec<Value>> = Vec::new();
        if self.all {
            // UNION ALL：全部行入结果并入队。
            for row in anchor_rows {
                queue.push(row.clone());
                results.push(row);
            }
        } else {
            // UNION：全局去重集（首现序）；幸存行补 seen 副本入账，重复行出账。
            for row in anchor_rows {
                let bytes = row_bytes(&row);
                if seen.insert(row.clone()) {
                    budget.charge(bytes)?;
                    results.push(row.clone());
                    queue.push(row);
                } else {
                    budget.release(bytes);
                }
            }
        }

        // 逐迭代求值：每轮把步进树中本名 RecurseRef 替换为上轮增量行集后重建
        // 执行器。UNION ALL 空增量即停；UNION 去重集无新行即不动点停止。
        // 队列副本按语句预算入账、随轮出账（驻留口径诚实）。
        while !queue.is_empty() {
            let queue_bytes = rows_bytes(&queue);
            budget.charge(queue_bytes)?;
            let replaced = replace_recurse_ref(self.step.clone(), &self.name, Arc::new(queue));
            let mut step_executor = crate::pipeline::create_executor_from_plan(
                replaced,
                &self.database,
                self.tx_id,
                self.snapshot.clone(),
                &self.routed_tables,
                &budget,
            )
            .await?;
            let delta = Self::drain(&mut step_executor, &budget).await?;
            drop(step_executor);
            budget.release(queue_bytes);

            let mut next_queue = Vec::new();
            if self.all {
                for row in delta {
                    next_queue.push(row.clone());
                    results.push(row);
                }
            } else {
                for row in delta {
                    let bytes = row_bytes(&row);
                    if seen.insert(row.clone()) {
                        budget.charge(bytes)?;
                        results.push(row.clone());
                        next_queue.push(row);
                    } else {
                        budget.release(bytes);
                    }
                }
            }
            queue = next_queue;
        }

        self.rows = results;
        self.index = 0;
        Ok(())
    }
}

#[async_trait]
impl Executor for RecursiveCteExecutor {
    async fn next(&mut self) -> storage::Result<Option<ExecResult>> {
        if !self.evaluated {
            self.evaluate().await?;
            self.evaluated = true;
        }
        if self.index < self.rows.len() {
            let row = self.rows[self.index].clone();
            self.index += 1;
            Ok(Some(ExecResult::Row(row)))
        } else {
            Ok(None)
        }
    }
}

/// 纯函数：把步进计划树中**本名** `RecurseRef` 原地替换为携带 `rows` 行集的
/// 同节点（穷举 `PhysicalPlan` 全变体，编译闭合；无 RecurseRef 子树原样返回）。
/// 嵌套 `RecursiveCte` 子树不进入——其内部 `RecurseRef` 属该定义，行集由其
/// 自身执行器注入。
pub(crate) fn replace_recurse_ref(
    plan: PhysicalPlan,
    name: &str,
    rows: Arc<Vec<Vec<Value>>>,
) -> PhysicalPlan {
    match plan {
        PhysicalPlan::RecurseRef(mut node) => {
            if node.name == name {
                node.rows = Some(rows);
            }
            PhysicalPlan::RecurseRef(node)
        }
        PhysicalPlan::RecursiveCte(node) => PhysicalPlan::RecursiveCte(node),
        PhysicalPlan::Filter(mut node) => {
            node.input = Box::new(replace_recurse_ref(*node.input, name, rows));
            PhysicalPlan::Filter(node)
        }
        PhysicalPlan::Sort(mut node) => {
            node.input = Box::new(replace_recurse_ref(*node.input, name, rows));
            PhysicalPlan::Sort(node)
        }
        PhysicalPlan::Limit(mut node) => {
            node.input = Box::new(replace_recurse_ref(*node.input, name, rows));
            PhysicalPlan::Limit(node)
        }
        PhysicalPlan::Projection(mut node) => {
            node.input = Box::new(replace_recurse_ref(*node.input, name, rows));
            PhysicalPlan::Projection(node)
        }
        PhysicalPlan::Distinct(mut node) => {
            node.input = Box::new(replace_recurse_ref(*node.input, name, rows));
            PhysicalPlan::Distinct(node)
        }
        PhysicalPlan::Aggregate(mut node) => {
            node.input = Box::new(replace_recurse_ref(*node.input, name, rows));
            PhysicalPlan::Aggregate(node)
        }
        PhysicalPlan::Window(mut node) => {
            node.input = Box::new(replace_recurse_ref(*node.input, name, rows));
            PhysicalPlan::Window(node)
        }
        PhysicalPlan::Having(mut node) => {
            node.input = Box::new(replace_recurse_ref(*node.input, name, rows));
            PhysicalPlan::Having(node)
        }
        PhysicalPlan::Join(mut node) => {
            node.left = Box::new(replace_recurse_ref(*node.left, name, rows.clone()));
            node.right = Box::new(replace_recurse_ref(*node.right, name, rows));
            PhysicalPlan::Join(node)
        }
        PhysicalPlan::SortMergeJoin(mut node) => {
            node.left = Box::new(replace_recurse_ref(*node.left, name, rows.clone()));
            node.right = Box::new(replace_recurse_ref(*node.right, name, rows));
            PhysicalPlan::SortMergeJoin(node)
        }
        PhysicalPlan::NestedLoopJoin(mut node) => {
            node.left = Box::new(replace_recurse_ref(*node.left, name, rows.clone()));
            node.right = Box::new(replace_recurse_ref(*node.right, name, rows));
            PhysicalPlan::NestedLoopJoin(node)
        }
        PhysicalPlan::SemiJoin(mut node) => {
            node.left = Box::new(replace_recurse_ref(*node.left, name, rows.clone()));
            node.right = Box::new(replace_recurse_ref(*node.right, name, rows));
            PhysicalPlan::SemiJoin(node)
        }
        PhysicalPlan::AntiJoin(mut node) => {
            node.left = Box::new(replace_recurse_ref(*node.left, name, rows.clone()));
            node.right = Box::new(replace_recurse_ref(*node.right, name, rows));
            PhysicalPlan::AntiJoin(node)
        }
        PhysicalPlan::SubqueryEval(mut node) => {
            node.input = Box::new(replace_recurse_ref(*node.input, name, rows.clone()));
            node.subquery = Box::new(replace_recurse_ref(*node.subquery, name, rows));
            PhysicalPlan::SubqueryEval(node)
        }
        PhysicalPlan::ScalarSubqueryFilter(mut node) => {
            node.input = Box::new(replace_recurse_ref(*node.input, name, rows.clone()));
            for binding in &mut node.bindings {
                let subquery =
                    std::mem::replace(&mut binding.subquery, Box::new(PhysicalPlan::SingleRow));
                binding.subquery = Box::new(replace_recurse_ref(*subquery, name, rows.clone()));
            }
            PhysicalPlan::ScalarSubqueryFilter(node)
        }
        PhysicalPlan::DerivedScan(mut node) => {
            node.subquery = Box::new(replace_recurse_ref(*node.subquery, name, rows));
            PhysicalPlan::DerivedScan(node)
        }
        PhysicalPlan::SetOperation(mut node) => {
            node.left = Box::new(replace_recurse_ref(*node.left, name, rows.clone()));
            node.right = Box::new(replace_recurse_ref(*node.right, name, rows));
            PhysicalPlan::SetOperation(node)
        }
        PhysicalPlan::Explain(mut node) => {
            node.input = Box::new(replace_recurse_ref(*node.input, name, rows));
            PhysicalPlan::Explain(node)
        }
        PhysicalPlan::InsertSelect(mut node) => {
            node.source = Box::new(replace_recurse_ref(*node.source, name, rows));
            PhysicalPlan::InsertSelect(node)
        }
        PhysicalPlan::CreateTableAsSelect(mut node) => {
            node.select = Box::new(replace_recurse_ref(*node.select, name, rows));
            PhysicalPlan::CreateTableAsSelect(node)
        }
        // 叶与不携带步进子树的变体：原样返回。
        PhysicalPlan::Scan(_)
        | PhysicalPlan::DataScan(_)
        | PhysicalPlan::IndexScan(_)
        | PhysicalPlan::IndexScanAll(_)
        | PhysicalPlan::IndexRangeScan(_)
        | PhysicalPlan::Insert(_)
        | PhysicalPlan::Upsert(_)
        | PhysicalPlan::Update(_)
        | PhysicalPlan::Delete(_)
        | PhysicalPlan::CreateTable(_)
        | PhysicalPlan::CreateIndex(_)
        | PhysicalPlan::DropIndex(_)
        | PhysicalPlan::AlterTable(_)
        | PhysicalPlan::Truncate(_)
        | PhysicalPlan::CreateView(_)
        | PhysicalPlan::DropView(_)
        | PhysicalPlan::DropTable(_)
        | PhysicalPlan::Analyze(_)
        | PhysicalPlan::Call(_)
        | PhysicalPlan::SingleRow => plan,
    }
}
