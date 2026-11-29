use crate::database::Database;
use crate::network::protocol::{to_response, Request, Response};
use crate::result::ColumnMeta;
use std::sync::Arc;

pub struct SqlHandler {
    database: Arc<Database>,
}

impl SqlHandler {
    pub fn new(database: Arc<Database>) -> Self {
        Self { database }
    }

    pub async fn execute(&self, request: Request) -> Response {
        let sql = match request.sql() {
            Some(sql) => sql.to_string(),
            None => {
                return match request {
                    Request::Ping => Response::Pong,
                    _ => Response::Error {
                        message: "Unknown request".to_string(),
                        sqlstate: None,
                    },
                };
            }
        };

        // MS31-T01：库入口返回类型化结果——协议面在此边界转换（Ping 在
        // 调用库入口前本地处理，不进类型化结果）。
        to_response(self.database.execute_sql(&sql).await)
    }

    /// MS60 ISS47：PG Simple Query 专用执行——响应 + 声明列类型侧信道。
    ///
    /// 执行入口与 [`Self::execute`] 同源（`execute_sql`，库语义零变化）；
    /// 声明列独立取 describe 链（`prepare` → `describe`，声明 only 语义，
    /// 无值推导兜底）。prepare 或 describe 任一 `Err`（解析/计划错误面与
    /// 执行同源）→ `None`，渲染侧回退既有首行样本臂（字节不变）。
    /// 每条 'Q' 独立调用 prepare + describe，语句对象即弃——不引入会话级
    /// 缓存、不记录语句历史或任何运行身份。
    pub async fn execute_for_pg(&self, request: Request) -> (Response, Option<Vec<ColumnMeta>>) {
        let sql = match request.sql() {
            Some(sql) => sql.to_string(),
            None => {
                let response = match request {
                    Request::Ping => Response::Pong,
                    _ => Response::Error {
                        message: "Unknown request".to_string(),
                        sqlstate: None,
                    },
                };
                return (response, None);
            }
        };

        let response = to_response(self.database.execute_sql(&sql).await);

        // 声明列只在 QueryResult 臂被 RowDescription 渲染消费；其余响应臂
        // （DDL/Ping/Error）不取 describe——渲染行为与无条件取列等价，
        // 非查询路径少一次 parse+plan。
        let declared = match &response {
            Response::QueryResult { .. } => match self.database.prepare(&sql).await {
                Ok(statement) => match statement.describe().await {
                    Ok(description) => description.columns,
                    Err(_) => None,
                },
                Err(_) => None,
            },
            _ => None,
        };

        (response, declared)
    }
}
