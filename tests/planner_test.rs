//! Plan builder integration tests
//!
//! Tests for PlanBuilder converting SQL AST to PhysicalPlan

use rtsql::{parse_sql, ColumnConstraint, ColumnType, PhysicalPlan, PlanBuilder};
use rtsql::storage::catalog::StoredCheck;

fn setup_builder() -> PlanBuilder {
    let mut builder = PlanBuilder::new();
    builder.register_table("users", vec!["id".into(), "name".into()], "id");
    builder
}

#[test]
fn test_select_by_pk() {
    let sql = "SELECT id, name FROM users WHERE id = 1";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::IndexScan(node) => {
            assert_eq!(node.table_name, "users");
            assert_eq!(node.columns, vec!["id", "name"]);
        }
        _ => panic!("Expected IndexScan, got {:?}", plan),
    }
}

#[test]
fn test_select_scan() {
    let sql = "SELECT id, name FROM users";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    // M19: no-WHERE SELECT now routes to DataScan (skip index layer).
    match plan {
        PhysicalPlan::DataScan(node) => {
            assert_eq!(node.table_name, "users");
            assert_eq!(node.columns, vec!["id", "name"]);
        }
        _ => panic!("Expected DataScan, got {:?}", plan),
    }
}

#[test]
fn test_insert() {
    let sql = "INSERT INTO users (id, name) VALUES (1, 'Alice')";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::Insert(node) => {
            assert_eq!(node.table_name, "users");
            assert_eq!(node.columns, vec!["id", "name"]);
            assert_eq!(node.values.len(), 1);
            assert_eq!(node.values[0].len(), 2);
        }
        _ => panic!("Expected Insert, got {:?}", plan),
    }
}

#[test]
fn test_update() {
    let sql = "UPDATE users SET name = 'Bob' WHERE id = 1";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::Update(node) => {
            assert_eq!(node.table_name, "users");
            // change 2026-10-03-practical-core-gaps T8：节点多列化校准——
            // 单字面量赋值语义逐字节（Literal 臂承载）。
            assert_eq!(node.assignments.len(), 1);
            assert_eq!(node.assignments[0].column, "name");
            assert_eq!(
                node.assignments[0].value,
                rtsql::executor::UpdateValue::Literal(rtsql::Value::String("Bob".to_string()))
            );
        }
        _ => panic!("Expected Update, got {:?}", plan),
    }
}

#[test]
fn test_delete() {
    let sql = "DELETE FROM users WHERE id = 1";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::Delete(node) => {
            assert_eq!(node.table_name, "users");
        }
        _ => panic!("Expected Delete, got {:?}", plan),
    }
}

#[test]
fn test_table_not_found() {
    let sql = "SELECT id FROM nonexistent";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder();
    let result = builder.build_plan(&stmts[0]);

    assert!(result.is_err());
}

#[test]
fn test_invalid_where_not_pk() {
    // MS07-T06: non-PK WHERE without OR is pushed into DataScan
    // (row-level predicate, no Filter node).
    let sql = "SELECT id, name FROM users WHERE name = 'Alice'";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::DataScan(node) => {
            assert_eq!(node.table_name, "users");
            assert!(node.predicate.is_some());
        }
        _ => panic!("Expected DataScan with pushed predicate, got {:?}", plan),
    }
}

#[test]
fn test_unsupported_statement() {
    // ALTER TABLE is not supported
    let sql = "ALTER TABLE test ADD COLUMN name VARCHAR(100)";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder();
    let result = builder.build_plan(&stmts[0]);

    assert!(result.is_err());
}

// ============================================================================
// DDL Tests (Task 5: CREATE TABLE / DROP TABLE parsing)
// ============================================================================

#[test]
fn test_build_create_table() {
    let sql = "CREATE TABLE users (id INT PRIMARY KEY, name VARCHAR(100) NOT NULL)";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = PlanBuilder::new();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::CreateTable(node) => {
            assert_eq!(node.table_name, "users");
            assert_eq!(node.columns.len(), 2);

            // First column: id INT PRIMARY KEY
            assert_eq!(node.columns[0].name, "id");
            assert_eq!(node.columns[0].data_type, ColumnType::Int);
            assert!(node.columns[0].constraints.is_empty()); // PK extracted separately
            assert_eq!(node.primary_key, Some("id".to_string()));

            // Second column: name VARCHAR(100) NOT NULL
            assert_eq!(node.columns[1].name, "name");
            assert_eq!(node.columns[1].data_type, ColumnType::String);
            assert_eq!(node.columns[1].constraints.len(), 1);
            assert!(matches!(
                node.columns[1].constraints[0],
                ColumnConstraint::NotNull
            ));
        }
        _ => panic!("Expected CreateTable, got {:?}", plan),
    }
}

/// MS66 Iter000 T2 起显式主键放开可键控类型——五类型 × 列级/表级矩阵建表
/// 成功（原「仅 INTEGER」点名拒绝随之移除）；AUTOINCREMENT 的 INTEGER-only
/// 门不受影响（见 autoincrement_declaration_is_position_and_type_checked）。
/// INTEGER 声明全形态与隐式主键（无 PK 声明）保持既有可达。
#[test]
fn test_create_table_explicit_primary_key_types_accepted() {
    // 可键控类型 × 两形态（列级 / 表级）接受矩阵（原拒绝矩阵翻转）。
    for ty in ["FLOAT", "TEXT", "BOOLEAN", "DATE", "TIMESTAMP"] {
        let column_level = format!("CREATE TABLE s (name {ty} PRIMARY KEY, v INT)");
        let stmts = parse_sql(&column_level).unwrap();
        let mut builder = PlanBuilder::new();
        match builder.build_plan(&stmts[0]).unwrap() {
            PhysicalPlan::CreateTable(node) => {
                assert_eq!(node.primary_key, Some("name".to_string()), "{ty}");
            }
            other => panic!("column-level {ty} must be accepted, got {other:?}"),
        }

        let table_level = format!("CREATE TABLE s (name {ty}, v INT, PRIMARY KEY(name))");
        let stmts = parse_sql(&table_level).unwrap();
        let mut builder = PlanBuilder::new();
        match builder.build_plan(&stmts[0]).unwrap() {
            PhysicalPlan::CreateTable(node) => {
                assert_eq!(node.primary_key, Some("name".to_string()), "{ty}");
            }
            other => panic!("table-level {ty} must be accepted, got {other:?}"),
        }
    }

    // INTEGER 声明全形态保持可达（含 INT 别名拼写，经 convert_data_type 归一）。
    for ddl in [
        "CREATE TABLE s (id INT PRIMARY KEY, v INT)",
        "CREATE TABLE s (id INTEGER PRIMARY KEY, v INT)",
        "CREATE TABLE s (id INT, v INT, PRIMARY KEY(id))",
    ] {
        let stmts = parse_sql(ddl).unwrap();
        let mut builder = PlanBuilder::new();
        let plan = builder.build_plan(&stmts[0]).unwrap();
        match plan {
            PhysicalPlan::CreateTable(node) => {
                assert_eq!(node.primary_key, Some("id".to_string()), "{ddl}");
            }
            other => panic!("Expected CreateTable for {ddl}, got {other:?}"),
        }
    }

    // 隐式主键（无 PK 声明）不受检查波及。
    let stmts = parse_sql("CREATE TABLE s (name TEXT, v INT)").unwrap();
    let mut builder = PlanBuilder::new();
    let plan = builder.build_plan(&stmts[0]).unwrap();
    match plan {
        PhysicalPlan::CreateTable(node) => {
            assert_eq!(node.primary_key, None);
        }
        other => panic!("Expected CreateTable, got {other:?}"),
    }
}

#[test]
fn test_build_create_table_with_defaults() {
    let sql = "CREATE TABLE items (id INT, name TEXT DEFAULT 'unnamed', active BOOL)";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = PlanBuilder::new();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::CreateTable(node) => {
            assert_eq!(node.table_name, "items");
            assert_eq!(node.columns.len(), 3);

            // Check default value constraint
            assert_eq!(node.columns[1].constraints.len(), 1);
            match &node.columns[1].constraints[0] {
                ColumnConstraint::DefaultValue(v) => {
                    assert_eq!(v, &rtsql::Value::String("unnamed".to_string()));
                }
                _ => panic!("Expected DefaultValue constraint"),
            }

            // No primary key
            assert_eq!(node.primary_key, None);
        }
        _ => panic!("Expected CreateTable, got {:?}", plan),
    }
}

#[test]
fn test_build_create_table_various_types() {
    let sql = "CREATE TABLE test (a INT, b BIGINT, c FLOAT, d DOUBLE, e REAL, f TEXT, g VARCHAR(50), h BOOLEAN, i BOOL)";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = PlanBuilder::new();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::CreateTable(node) => {
            assert_eq!(node.table_name, "test");
            assert_eq!(node.columns.len(), 9);

            // Check type mappings
            assert_eq!(node.columns[0].data_type, ColumnType::Int); // INT
            assert_eq!(node.columns[1].data_type, ColumnType::Int); // BIGINT -> Int
            assert_eq!(node.columns[2].data_type, ColumnType::Float); // FLOAT
            assert_eq!(node.columns[3].data_type, ColumnType::Float); // DOUBLE -> Float
            assert_eq!(node.columns[4].data_type, ColumnType::Float); // REAL -> Float
            assert_eq!(node.columns[5].data_type, ColumnType::String); // TEXT -> String
            assert_eq!(node.columns[6].data_type, ColumnType::String); // VARCHAR -> String
            assert_eq!(node.columns[7].data_type, ColumnType::Bool); // BOOLEAN
            assert_eq!(node.columns[8].data_type, ColumnType::Bool); // BOOL
        }
        _ => panic!("Expected CreateTable, got {:?}", plan),
    }
}

#[test]
fn test_build_drop_table() {
    let sql = "DROP TABLE users";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = PlanBuilder::new();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::DropTable(node) => {
            assert_eq!(node.table_name, "users");
            assert!(!node.if_exists);
        }
        _ => panic!("Expected DropTable, got {:?}", plan),
    }
}

#[test]
fn test_build_drop_table_if_exists() {
    let sql = "DROP TABLE IF EXISTS users";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = PlanBuilder::new();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::DropTable(node) => {
            assert_eq!(node.table_name, "users");
            assert!(node.if_exists);
        }
        _ => panic!("Expected DropTable, got {:?}", plan),
    }
}

#[test]
fn test_create_table_empty_columns_error() {
    // Note: SQL parser might not accept empty column list, but we test the logic anyway
    // This would need to be tested with a manually constructed Statement or via error handling
    // For now, we test that a table with columns works
    let sql = "CREATE TABLE test (id INT)";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = PlanBuilder::new();
    let plan = builder.build_plan(&stmts[0]);

    // Should succeed with one column
    assert!(plan.is_ok());
}

#[test]
fn test_create_table_multiple_pk_error() {
    // Table constraint with composite primary key (should error)
    // Note: Our implementation only supports single-column PK
    // Testing via table constraint: PRIMARY KEY (col1, col2)
    // This is complex to construct, so we'll test through the error path
    // when implementing
}

// ============================================================================
// WHERE Expression Tests (Task 9: WHERE parsing + Filter plan)
// ============================================================================

#[test]
fn test_build_where_comparison() {
    // WHERE id > 10 (comparison predicate)
    let sql = "SELECT id, name FROM users WHERE id > 10";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::DataScan(node) => {
            assert_eq!(node.table_name, "users");
            // MS07-T06: comparison predicate is pushed into DataScan.
            assert!(node.predicate.is_some());
        }
        _ => panic!("Expected DataScan plan for non-PK WHERE, got {:?}", plan),
    }
}

#[test]
fn test_build_where_logical_and() {
    // WHERE id > 10 AND id < 100 (logical AND predicate)
    let sql = "SELECT id, name FROM users WHERE id > 10 AND id < 100";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::DataScan(node) => {
            assert_eq!(node.table_name, "users");
            // MS07-T06: AND chain is pushdown-eligible.
            assert!(node.predicate.is_some());
        }
        _ => panic!("Expected DataScan plan for complex WHERE, got {:?}", plan),
    }
}

#[test]
fn test_build_where_comparison_operators() {
    // Test all comparison operators: =, !=, >, <, >=, <=
    let test_cases = vec![
        ("SELECT id FROM users WHERE id = 5", "eq"),
        ("SELECT id FROM users WHERE id != 5", "ne"),
        ("SELECT id FROM users WHERE id > 5", "gt"),
        ("SELECT id FROM users WHERE id < 5", "lt"),
        ("SELECT id FROM users WHERE id >= 5", "ge"),
        ("SELECT id FROM users WHERE id <= 5", "le"),
    ];

    for (sql, _op_name) in test_cases {
        let stmts = parse_sql(sql).unwrap();
        let mut builder = setup_builder();
        let plan = builder.build_plan(&stmts[0]).unwrap();

        match plan {
            PhysicalPlan::Filter(_) => {} // OR-shaped / complex PK forms keep Filter
            PhysicalPlan::DataScan(_) => {} // MS07-T06: pushdown-eligible WHERE
            PhysicalPlan::IndexScan(_) => {} // = might still use index scan
            _ => panic!(
                "Expected Filter, DataScan or IndexScan for WHERE, got {:?}",
                plan
            ),
        }
    }
}

#[test]
fn test_build_where_column_comparison() {
    // WHERE name = 'Alice' (non-PK column)
    let sql = "SELECT id, name FROM users WHERE name = 'Alice'";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::DataScan(node) => {
            assert_eq!(node.table_name, "users");
            assert!(node.predicate.is_some());
        }
        _ => panic!("Expected DataScan with pushed predicate, got {:?}", plan),
    }
}

#[test]
fn test_build_where_logical_or() {
    // WHERE id < 10 OR id > 100 (logical OR predicate)
    let sql = "SELECT id, name FROM users WHERE id < 10 OR id > 100";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::Filter(node) => {
            assert_eq!(node.table_name, "users");
        }
        _ => panic!("Expected Filter plan for OR WHERE, got {:?}", plan),
    }
}

// ============================================================================
// ORDER BY + LIMIT/OFFSET Tests (Task 7: M9 Phase 2)
// ============================================================================

#[test]
fn test_parse_order_by_single_column_asc() {
    let mut builder = PlanBuilder::new();
    builder.register_table(
        "users",
        vec!["id".into(), "name".into(), "age".into()],
        "id",
    );

    let sql = "SELECT id, name FROM users ORDER BY age ASC";
    let stmt = parse_sql(sql).unwrap().first().unwrap().clone();
    let plan = builder.build_plan(&stmt).unwrap();

    match plan {
        PhysicalPlan::Sort(node) => {
            assert_eq!(node.order_by.len(), 1);
            assert_eq!(node.order_by[0].column, "age");
            assert!(node.order_by[0].asc);
        }
        _ => panic!("Expected Sort plan"),
    }
}

#[test]
fn test_parse_order_by_multi_column() {
    let mut builder = PlanBuilder::new();
    builder.register_table(
        "users",
        vec!["id".into(), "name".into(), "age".into()],
        "id",
    );

    let sql = "SELECT * FROM users ORDER BY age DESC, name ASC";
    let stmt = parse_sql(sql).unwrap().first().unwrap().clone();
    let plan = builder.build_plan(&stmt).unwrap();

    match plan {
        PhysicalPlan::Sort(node) => {
            assert_eq!(node.order_by.len(), 2);
            assert_eq!(node.order_by[0].column, "age");
            assert!(!node.order_by[0].asc);
            assert_eq!(node.order_by[1].column, "name");
            assert!(node.order_by[1].asc);
        }
        _ => panic!("Expected Sort plan"),
    }
}

#[test]
fn test_parse_limit_only() {
    let mut builder = PlanBuilder::new();
    builder.register_table("users", vec!["id".into(), "name".into()], "id");

    let sql = "SELECT * FROM users LIMIT 10";
    let stmt = parse_sql(sql).unwrap().first().unwrap().clone();
    let plan = builder.build_plan(&stmt).unwrap();

    match plan {
        PhysicalPlan::Limit(node) => {
            assert_eq!(node.limit, 10);
            assert_eq!(node.offset, 0);
        }
        _ => panic!("Expected Limit plan"),
    }
}

#[test]
fn test_parse_limit_with_offset() {
    let mut builder = PlanBuilder::new();
    builder.register_table("users", vec!["id".into(), "name".into()], "id");

    let sql = "SELECT * FROM users LIMIT 5 OFFSET 10";
    let stmt = parse_sql(sql).unwrap().first().unwrap().clone();
    let plan = builder.build_plan(&stmt).unwrap();

    match plan {
        PhysicalPlan::Limit(node) => {
            assert_eq!(node.limit, 5);
            assert_eq!(node.offset, 10);
        }
        _ => panic!("Expected Limit plan"),
    }
}

#[test]
fn test_parse_order_by_with_limit() {
    let mut builder = PlanBuilder::new();
    builder.register_table(
        "users",
        vec!["id".into(), "name".into(), "age".into()],
        "id",
    );

    let sql = "SELECT * FROM users ORDER BY age DESC LIMIT 10 OFFSET 5";
    let stmt = parse_sql(sql).unwrap().first().unwrap().clone();
    let plan = builder.build_plan(&stmt).unwrap();

    // 期望：Limit -> Sort -> Scan
    match plan {
        PhysicalPlan::Limit(limit_node) => {
            assert_eq!(limit_node.limit, 10);
            assert_eq!(limit_node.offset, 5);

            match *limit_node.input {
                PhysicalPlan::Sort(sort_node) => {
                    assert_eq!(sort_node.order_by[0].column, "age");
                    assert!(!sort_node.order_by[0].asc);
                }
                _ => panic!("Expected Sort inside Limit"),
            }
        }
        _ => panic!("Expected Limit plan"),
    }
}

// ============================================================================
// JOIN Tests (Task 6: M12 INNER JOIN parsing)
// ============================================================================

#[test]
fn test_build_join_two_tables() {
    let mut builder = PlanBuilder::new();
    builder.register_table("orders", vec!["id".into(), "user_id".into()], "id");
    builder.register_table("users", vec!["id".into(), "name".into()], "id");

    let sql = "SELECT * FROM orders JOIN users ON orders.user_id = users.id";
    let stmts = parse_sql(sql).unwrap();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::Join(join_node) => {
            // 验证左表是 Scan(orders)
            match join_node.left.as_ref() {
                PhysicalPlan::Scan(scan) => {
                    assert_eq!(scan.table_name, "orders");
                }
                _ => panic!("Expected left to be Scan"),
            }

            // 验证右表是 Scan(users)
            match join_node.right.as_ref() {
                PhysicalPlan::Scan(scan) => {
                    assert_eq!(scan.table_name, "users");
                }
                _ => panic!("Expected right to be Scan"),
            }

            // 验证 ON 条件
            assert_eq!(join_node.conditions.len(), 1);
            assert_eq!(
                join_node.conditions[0].left_column.table,
                Some("orders".to_string())
            );
            assert_eq!(join_node.conditions[0].left_column.column, "user_id");
            assert_eq!(
                join_node.conditions[0].right_column.table,
                Some("users".to_string())
            );
            assert_eq!(join_node.conditions[0].right_column.column, "id");
        }
        _ => panic!("Expected Join plan"),
    }
}

#[test]
fn test_build_join_and_conditions() {
    let mut builder = PlanBuilder::new();
    builder.register_table(
        "orders",
        vec!["id".into(), "user_id".into(), "status".into()],
        "id",
    );
    builder.register_table(
        "users",
        vec!["id".into(), "name".into(), "status".into()],
        "id",
    );

    let sql = "SELECT * FROM orders JOIN users ON orders.user_id = users.id AND orders.status = users.status";
    let stmts = parse_sql(sql).unwrap();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::Join(join_node) => {
            assert_eq!(join_node.conditions.len(), 2);
        }
        _ => panic!("Expected Join plan"),
    }
}

#[test]
fn test_build_join_three_tables() {
    let mut builder = PlanBuilder::new();
    builder.register_table(
        "orders",
        vec!["id".into(), "user_id".into(), "product_id".into()],
        "id",
    );
    builder.register_table("users", vec!["id".into(), "name".into()], "id");
    builder.register_table("products", vec!["id".into(), "name".into()], "id");

    let sql = "SELECT * FROM orders JOIN users ON orders.user_id = users.id JOIN products ON orders.product_id = products.id";
    let stmts = parse_sql(sql).unwrap();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    // 顶层应该是 Join(Join(orders, users), products)
    match plan {
        PhysicalPlan::Join(outer_join) => {
            // 外层右表是 products
            match outer_join.right.as_ref() {
                PhysicalPlan::Scan(scan) => {
                    assert_eq!(scan.table_name, "products");
                }
                _ => panic!("Expected outer right to be Scan(products)"),
            }

            // 外层左表是 Join(orders, users)
            match outer_join.left.as_ref() {
                PhysicalPlan::Join(inner_join) => {
                    match inner_join.left.as_ref() {
                        PhysicalPlan::Scan(scan) => assert_eq!(scan.table_name, "orders"),
                        _ => panic!("Expected inner left to be Scan(orders)"),
                    }
                    match inner_join.right.as_ref() {
                        PhysicalPlan::Scan(scan) => assert_eq!(scan.table_name, "users"),
                        _ => panic!("Expected inner right to be Scan(users)"),
                    }
                }
                _ => panic!("Expected outer left to be Join"),
            }
        }
        _ => panic!("Expected outer Join plan"),
    }
}

#[test]
fn test_join_ambiguous_column_error() {
    let mut builder = PlanBuilder::new();
    builder.register_table("orders", vec!["id".into()], "id");
    builder.register_table("users", vec!["id".into()], "id");

    let sql = "SELECT id FROM orders JOIN users ON orders.user_id = users.id";
    let stmts = parse_sql(sql).unwrap();
    let result = builder.build_plan(&stmts[0]);

    // 应该报错（id 列在两表都存在）
    assert!(result.is_err());
}

// ===========================================================================
// MS11-T01 T3: 新 WHERE 形态的路由形态断言（追加段）
// - BETWEEN/LIKE/IS NULL：无 OR、非 PK 等值 → 谓词下推 DataScan
// - IN/NOT IN：脱糖构造即含 OR → 保留 Filter 包装（保守基线）
// ===========================================================================

/// BETWEEN 纯 AND 脱糖 → DataScan 装入谓词（无 Filter 节点）
#[test]
fn test_between_pushes_predicate_into_datascand() {
    let sql = "SELECT id, name FROM users WHERE name BETWEEN 'a' AND 'z'";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::DataScan(node) => {
            assert!(
                node.predicate.is_some(),
                "BETWEEN 脱糖为纯 AND，必须下推进 DataScan"
            );
        }
        other => panic!("Expected DataScan with pushed BETWEEN, got {:?}", other),
    }
}

/// IN 常量列表脱糖为 OR 链 → Filter(DataScan) 包装，谓词不下推
#[test]
fn test_in_keeps_filter_over_datascand() {
    let sql = "SELECT id, name FROM users WHERE id IN (1, 2)";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::Filter(node) => match node.input.as_ref() {
            PhysicalPlan::DataScan(inner) => {
                assert!(inner.predicate.is_none(), "IN 含 OR，谓词必须留在 Filter");
            }
            other => panic!("Expected Filter over DataScan, got {:?}", other),
        },
        other => panic!("Expected Filter for IN, got {:?}", other),
    }
}

/// NOT IN = Not 包装 OR 链 → 同样保留 Filter
#[test]
fn test_not_in_keeps_filter() {
    let sql = "SELECT id, name FROM users WHERE id NOT IN (1, 2)";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::Filter(node) => match node.input.as_ref() {
            PhysicalPlan::DataScan(inner) => {
                assert!(inner.predicate.is_none());
            }
            other => panic!("Expected Filter over DataScan, got {:?}", other),
        },
        other => panic!("Expected Filter for NOT IN, got {:?}", other),
    }
}

/// LIKE 无 OR → 下推 DataScan
#[test]
fn test_like_pushes_predicate_into_datascand() {
    let sql = "SELECT id, name FROM users WHERE name LIKE 'A%'";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::DataScan(node) => assert!(node.predicate.is_some()),
        other => panic!("Expected DataScan with pushed LIKE, got {:?}", other),
    }
}

/// IS NULL / IS NOT NULL → 下推 DataScan
#[test]
fn test_is_null_pushes_predicate_into_datascand() {
    for sql in [
        "SELECT id, name FROM users WHERE name IS NULL",
        "SELECT id, name FROM users WHERE name IS NOT NULL",
    ] {
        let stmts = parse_sql(sql).unwrap();
        let mut builder = setup_builder();
        let plan = builder.build_plan(&stmts[0]).unwrap();
        match plan {
            PhysicalPlan::DataScan(node) => assert!(node.predicate.is_some(), "{sql}"),
            other => panic!(
                "Expected DataScan with pushed IS [NOT] NULL for {sql}, got {:?}",
                other
            ),
        }
    }
}

// ===========================================================================
// MS11-T01 T5 (I040): INSERT 负数字面量（追加段）
// ===========================================================================

/// `-<number>` 字面量折叠为负值入库
#[test]
fn test_insert_negative_number_literal_folds() {
    let sql = "INSERT INTO users (id, name) VALUES (-1, 'Bob')";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::Insert(node) => {
            assert_eq!(node.values[0][0], rtsql::executor::Value::Int(-1));
        }
        other => panic!(
            "Expected Insert with folded negative literal, got {:?}",
            other
        ),
    }
}

/// 非字面量（列引用）取负维持 UnsupportedValue 拒绝
#[test]
fn test_insert_non_literal_negation_rejected() {
    let sql = "INSERT INTO users (id, name) VALUES (-id, 'Bob')";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder();
    let result = builder.build_plan(&stmts[0]);

    match result {
        Err(e) => assert!(
            e.to_string().contains("Unsupported value type"),
            "列引用取负必须维持拒绝，实际: {e}"
        ),
        Ok(plan) => panic!("Expected UnsupportedValue rejection, got {:?}", plan),
    }
}

// ===========================================================================
// MS23 Iteration 000 — 约束诚实化（R2）
// ===========================================================================

/// MS63 T2（R1-S1）：列级 CHECK 声明接受——建表计划成功，约束按 D1 自动
/// 命名 `<table>_<col>_check`，表达式文本随计划携带（翻转 MS23 拒绝见证）。
#[test]
fn test_create_table_column_check_accepted() {
    let sql = "CREATE TABLE t (a INT CHECK (a > 0))";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = PlanBuilder::new();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::CreateTable(node) => {
            assert_eq!(node.checks.len(), 1, "column CHECK must be extracted");
            assert_eq!(node.checks[0].name, "t_a_check");
            assert_eq!(node.checks[0].expr, "a > 0");
        }
        other => panic!("Expected CreateTable, got {:?}", other),
    }
}

/// MS63 T2（R1-S9）：子查询形态 CHECK 建表计划期点名拒绝（能力名通道）。
#[test]
fn test_create_table_check_subquery_rejected() {
    let sql = "CREATE TABLE t (a INT, CHECK (a IN (SELECT 1)))";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = PlanBuilder::new();
    let result = builder.build_plan(&stmts[0]);

    match result {
        Err(e) => assert!(
            e.to_string().contains("CHECK SUBQUERY"),
            "CHECK 子查询必须点名拒绝，实际: {e}"
        ),
        Ok(plan) => panic!("Expected CHECK SUBQUERY rejection, got {:?}", plan),
    }
}

/// MS63 T2（R1-S9）：非确定性函数 NOW 点名拒绝。
#[test]
fn test_create_table_check_now_rejected() {
    let sql = "CREATE TABLE t (a INT, CHECK (NOW() > a))";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = PlanBuilder::new();
    let result = builder.build_plan(&stmts[0]);

    match result {
        Err(e) => assert!(
            e.to_string().contains("NOW"),
            "CHECK NOW() 必须点名拒绝，实际: {e}"
        ),
        Ok(plan) => panic!("Expected CHECK NOW rejection, got {:?}", plan),
    }
}

/// MS63 T2（R1-S9）：占位符点名拒绝。
#[test]
fn test_create_table_check_placeholder_rejected() {
    let sql = "CREATE TABLE t (a INT, CHECK (a > ?))";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = PlanBuilder::new();
    let result = builder.build_plan(&stmts[0]);

    match result {
        Err(e) => assert!(
            e.to_string().contains("CHECK PLACEHOLDER"),
            "CHECK 占位符必须点名拒绝，实际: {e}"
        ),
        Ok(plan) => panic!("Expected CHECK PLACEHOLDER rejection, got {:?}", plan),
    }
}

/// MS63 T2（R1-S9）：非目标表限定列引用点名拒绝。
#[test]
fn test_create_table_check_foreign_qualifier_rejected() {
    let sql = "CREATE TABLE t (a INT, CHECK (u.a > 0))";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = PlanBuilder::new();
    let result = builder.build_plan(&stmts[0]);

    match result {
        Err(e) => assert!(
            e.to_string().contains("FOREIGN TABLE REFERENCE"),
            "CHECK 外表限定必须点名拒绝，实际: {e}"
        ),
        Ok(plan) => panic!("Expected foreign qualifier rejection, got {:?}", plan),
    }
}

/// MS63 T2（R1-S15）：重复约束名建表计划期点名拒绝。
#[test]
fn test_create_table_duplicate_check_name_rejected() {
    let sql = "CREATE TABLE t (a INT, CONSTRAINT chk CHECK (a > 0), CONSTRAINT chk CHECK (a < 5))";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = PlanBuilder::new();
    let result = builder.build_plan(&stmts[0]);

    match result {
        Err(e) => assert!(
            e.to_string().contains("chk") && e.to_string().contains("duplicate"),
            "重复约束名必须点名拒绝，实际: {e}"
        ),
        Ok(plan) => panic!("Expected duplicate constraint name rejection, got {:?}", plan),
    }
}

/// MS23 1.1（R2-S2）→ MS65 Iter001（D5）翻转：列级 FOREIGN KEY（REFERENCES）
/// 建表声明不再整体点名拒绝——无父表注册通道（直呼 builder，父表 `o` 未注
/// 入）时按声明矩阵 (1) 点名「父表不存在」。完整声明成功面由
/// `tests/foreign_key_test.rs` 经真实入口覆盖。
#[test]
fn test_create_table_column_foreign_key_rejected() {
    let sql = "CREATE TABLE t (a INT REFERENCES o (x))";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = PlanBuilder::new();
    let result = builder.build_plan(&stmts[0]);

    match result {
        Err(e) => assert!(
            e.to_string().contains("references non-existent table 'o'"),
            "列级 FOREIGN KEY 父表缺失必须点名拒绝，实际: {e}"
        ),
        Ok(plan) => panic!("Expected FOREIGN KEY rejection, got {:?}", plan),
    }
}

/// MS23 1.1（R2-S3）：方言项（AUTO_INCREMENT）建表计划期点名拒绝
#[test]
fn test_create_table_dialect_specific_rejected() {
    let sql = "CREATE TABLE t (id INT AUTO_INCREMENT)";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = PlanBuilder::new();
    let result = builder.build_plan(&stmts[0]);

    match result {
        Err(e) => assert!(
            e.to_string()
                .contains("Unsupported constraint: dialect-specific"),
            "方言项必须点名拒绝，实际: {e}"
        ),
        Ok(plan) => panic!("Expected dialect-specific rejection, got {:?}", plan),
    }
}

/// MS61 Iteration 001（S14）：AUTOINCREMENT 位置/类型校验——顺序固定：
/// MS66 Iter000 T2 起非 INTEGER 显式主键放开——TEXT PK 不再落 PK 类型门，
/// AUTOINCREMENT 的 INTEGER-only 门成为该形态的第一拒绝点；`id INT
/// AUTOINCREMENT`（未声明 PK）报 AUTOINCREMENT (INTEGER PRIMARY KEY columns
/// only)。
#[test]
fn autoincrement_declaration_is_position_and_type_checked() {
    // 形态 1：TEXT PRIMARY KEY AUTOINCREMENT —— AUTOINCREMENT INTEGER-only 门
    let stmts = parse_sql("CREATE TABLE t (id TEXT PRIMARY KEY AUTOINCREMENT)").unwrap();
    match PlanBuilder::new().build_plan(&stmts[0]) {
        Err(e) => assert!(
            e.to_string()
                .contains("AUTOINCREMENT (INTEGER PRIMARY KEY columns only)"),
            "TEXT PK + AUTOINCREMENT 必须报 AUTOINCREMENT INTEGER-only，实际: {e}"
        ),
        Ok(plan) => panic!("Expected AUTOINCREMENT rejection, got {:?}", plan),
    }

    // 形态 2：AUTOINCREMENT 列未声明 PRIMARY KEY —— 位置校验
    let stmts = parse_sql("CREATE TABLE t (id INT AUTOINCREMENT)").unwrap();
    match PlanBuilder::new().build_plan(&stmts[0]) {
        Err(e) => assert!(
            e.to_string()
                .contains("AUTOINCREMENT (INTEGER PRIMARY KEY columns only)"),
            "非 PK 列 AUTOINCREMENT 必须点名拒绝，实际: {e}"
        ),
        Ok(plan) => panic!("Expected AUTOINCREMENT position rejection, got {:?}", plan),
    }
}

/// MS61 Iteration 001（R7 前半/S11）：AUTOINCREMENT PK 建表计划携带标记
/// `CreateTableNode.auto_increment_column == Some(pk 列名)`。
#[test]
fn autoincrement_plan_carries_auto_increment_column() {
    let sql = "CREATE TABLE t (id INTEGER PRIMARY KEY AUTOINCREMENT, b TEXT)";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = PlanBuilder::new();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::CreateTable(node) => {
            assert_eq!(node.primary_key.as_deref(), Some("id"));
            assert_eq!(
                node.auto_increment_column.as_deref(),
                Some("id"),
                "plan must carry the AUTOINCREMENT pk marker"
            );
        }
        other => panic!("Expected CreateTable, got {:?}", other),
    }
}

/// MS23 1.1（Preserve 见证）：`NULL`/`COMMENT` 无语义期望选项维持忽略
#[test]
fn test_create_table_null_and_comment_options_still_ignored() {
    let sql = "CREATE TABLE t (a INT NULL, b INT COMMENT 'note')";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = PlanBuilder::new();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::CreateTable(node) => {
            assert_eq!(node.columns.len(), 2);
            assert!(node.columns.iter().all(|c| c.constraints.is_empty()));
        }
        other => panic!("Expected CreateTable, got {:?}", other),
    }
}

/// MS63 T2（R1-S5）：表级 `CONSTRAINT name CHECK` 声明接受——用户名保留
///（翻转 MS23 拒绝见证）。
#[test]
fn test_create_table_table_level_check_accepted() {
    let sql = "CREATE TABLE t (a INT, CONSTRAINT chk CHECK (a > 0))";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = PlanBuilder::new();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::CreateTable(node) => {
            assert_eq!(node.checks.len(), 1, "table CHECK must be extracted");
            assert_eq!(node.checks[0].name, "chk", "user constraint name kept");
            assert_eq!(node.checks[0].expr, "a > 0");
        }
        other => panic!("Expected CreateTable, got {:?}", other),
    }
}

/// MS63 T2（R1-S5）：表级未命名 CHECK 自动命名 `<table>_check`。
#[test]
fn test_create_table_table_level_unnamed_check_auto_named() {
    let sql = "CREATE TABLE t (a INT, CHECK (a > 0))";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = PlanBuilder::new();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::CreateTable(node) => {
            assert_eq!(node.checks.len(), 1);
            assert_eq!(node.checks[0].name, "t_check");
            assert_eq!(node.checks[0].expr, "a > 0");
        }
        other => panic!("Expected CreateTable, got {:?}", other),
    }
}

/// MS63 T2（D1）：自动名冲突以 `_2` 起消歧（两个未命名表级 CHECK）。
#[test]
fn test_create_table_auto_check_names_disambiguated() {
    let sql = "CREATE TABLE t (a INT, CHECK (a > 0), CHECK (a < 5))";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = PlanBuilder::new();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::CreateTable(node) => {
            let names: Vec<&str> = node.checks.iter().map(|c| c.name.as_str()).collect();
            assert_eq!(names, vec!["t_check", "t_check_2"]);
            assert_eq!(node.checks[0].expr, "a > 0");
            assert_eq!(node.checks[1].expr, "a < 5");
        }
        other => panic!("Expected CreateTable, got {:?}", other),
    }
}

/// MS63 T2（R1-S1，Task First test）：列级 CHECK（age 形态）返回 CreateTable
/// 计划而非 `Unsupported constraint: CHECK`。
#[test]
fn create_table_column_level_check_accepted() {
    let sql = "CREATE TABLE t (age INT CHECK (age > 0))";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = PlanBuilder::new();
    let plan = builder
        .build_plan(&stmts[0])
        .expect("column-level CHECK must plan as CreateTable");

    match plan {
        PhysicalPlan::CreateTable(node) => {
            assert_eq!(node.table_name, "t");
            assert_eq!(node.checks.len(), 1);
            assert_eq!(node.checks[0].name, "t_age_check");
            assert_eq!(node.checks[0].expr, "age > 0");
        }
        other => panic!("Expected CreateTable, got {:?}", other),
    }
}

/// MS63 T2（D1）：列级与表级 CHECK 混合声明——列级自动名与表级用户名共存，
/// 提取序为列级在前、表级在后。
#[test]
fn test_create_table_mixed_check_extractions() {
    let sql = "CREATE TABLE t (a INT CHECK (a > 0), b INT, CONSTRAINT positive_b CHECK (b > 0))";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = PlanBuilder::new();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::CreateTable(node) => {
            let extracted: Vec<StoredCheck> = node.checks.clone();
            assert_eq!(extracted.len(), 2);
            assert_eq!(extracted[0].name, "t_a_check");
            assert_eq!(extracted[0].expr, "a > 0");
            assert_eq!(extracted[1].name, "positive_b");
            assert_eq!(extracted[1].expr, "b > 0");
        }
        other => panic!("Expected CreateTable, got {:?}", other),
    }
}

/// MS23 1.2（R2-S4）→ MS65 Iter001（D5）翻转：表级 FOREIGN KEY 建表声明
/// 不再整体点名拒绝——无父表注册通道（直呼 builder，父表 `o` 未注入）时
/// 按声明矩阵 (1) 点名「父表不存在」。完整声明成功面由
/// `tests/foreign_key_test.rs` 经真实入口覆盖。
#[test]
fn test_create_table_table_level_foreign_key_rejected() {
    let sql = "CREATE TABLE t (a INT, b INT, FOREIGN KEY (a) REFERENCES o (x))";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = PlanBuilder::new();
    let result = builder.build_plan(&stmts[0]);

    match result {
        Err(e) => assert!(
            e.to_string().contains("references non-existent table 'o'"),
            "表级 FOREIGN KEY 父表缺失必须点名拒绝，实际: {e}"
        ),
        Ok(plan) => panic!("Expected table-level FOREIGN KEY rejection, got {:?}", plan),
    }
}

/// MS23 1.2（Preserve 见证）：表级 PRIMARY KEY 既有消费路径保持
#[test]
fn test_create_table_table_level_primary_key_still_works() {
    let sql = "CREATE TABLE t (a INT, b INT, PRIMARY KEY (a))";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = PlanBuilder::new();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::CreateTable(node) => {
            assert_eq!(node.primary_key, Some("a".to_string()));
        }
        other => panic!("Expected CreateTable, got {:?}", other),
    }
}

// ===========================================================================
// MS23 Iteration 001 — UNIQUE DDL 策略面（R4）
// ===========================================================================

/// MS66 Iter002（D5/D6）：非 INT 列级 UNIQUE 建表放开（×5 类型矩阵）——
/// 原点名拒绝移除，列标志照常携带进 CreateTableNode（承载面登记扩展节）。
#[test]
fn test_create_table_non_int_column_unique_accepted() {
    let cases = [
        ("CREATE TABLE t (code VARCHAR(10) UNIQUE)", "String"),
        ("CREATE TABLE t (f FLOAT UNIQUE)", "Float"),
        ("CREATE TABLE t (b BOOL UNIQUE)", "Bool"),
        ("CREATE TABLE t (d DATE UNIQUE)", "Date"),
        ("CREATE TABLE t (ts TIMESTAMP UNIQUE)", "Timestamp"),
    ];
    for (sql, ty) in cases {
        let stmts = parse_sql(sql).unwrap();
        let mut builder = PlanBuilder::new();
        match builder.build_plan(&stmts[0]).unwrap() {
            PhysicalPlan::CreateTable(node) => {
                let col = node
                    .columns
                    .iter()
                    .find(|c| c.constraints.iter().any(|c| matches!(c, ColumnConstraint::Unique)))
                    .unwrap_or_else(|| panic!("{ty} UNIQUE column must carry the flag"));
                assert_eq!(col.name, node.columns[0].name, "{ty}");
            }
            other => panic!("{ty} column-level UNIQUE must be accepted, got {other:?}"),
        }
    }
}

/// MS23 2.4（R4-S2）：表级单列 UNIQUE(col) 等价映射列级标志——plan 中该列
/// 携带 Unique 约束（to_schema_column 折叠后 catalog 持久化与 dump 渲染自动正确）
#[test]
fn test_create_table_table_level_single_column_unique_maps_to_column_flag() {
    let sql = "CREATE TABLE t (id INT PRIMARY KEY, code INT, UNIQUE (code))";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = PlanBuilder::new();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::CreateTable(node) => {
            let code = node
                .columns
                .iter()
                .find(|c| c.name == "code")
                .expect("column 'code' must exist");
            assert!(
                code.constraints
                    .iter()
                    .any(|c| matches!(c, ColumnConstraint::Unique)),
                "table-level UNIQUE(code) must map onto the column: {:?}",
                code.constraints
            );
        }
        other => panic!("Expected CreateTable, got {:?}", other),
    }
}

/// MS66 Iter002（D5/D6）：表级组合 UNIQUE 放开——列名清单携带进
/// CreateTableNode（MS23 2.4 的点名拒绝随之移除）。
#[test]
fn test_create_table_composite_unique_carried_into_plan() {
    let sql = "CREATE TABLE t (a INT, b INT, UNIQUE (a, b))";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = PlanBuilder::new();
    let result = builder.build_plan(&stmts[0]);

    match result {
        Ok(PhysicalPlan::CreateTable(node)) => {
            assert_eq!(
                node.unique_constraints,
                vec![vec!["a".to_string(), "b".to_string()]],
                "composite UNIQUE must ride the plan node column-name lists"
            );
        }
        other => panic!("composite UNIQUE must be accepted, got {other:?}"),
    }
}

/// MS23 2.4（D6 消费裁定）：PK 列声明的 UNIQUE 消费为 PK 既有唯一性——
/// 建表成功不拒绝（自家 dump 的 `pk BOOL PRIMARY KEY NOT NULL UNIQUE`
/// 形态 restore 恒可达）；第二索引由承载面跳过 PK 列保证不建
#[test]
fn test_create_table_pk_column_unique_accepted() {
    let sql = "CREATE TABLE t (id INT PRIMARY KEY UNIQUE, v INT)";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = PlanBuilder::new();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::CreateTable(node) => {
            assert_eq!(node.primary_key, Some("id".to_string()));
            let id = node.columns.iter().find(|c| c.name == "id").unwrap();
            assert!(
                id.constraints
                    .iter()
                    .any(|c| matches!(c, ColumnConstraint::Unique)),
                "PK column UNIQUE flag stays on the column (consumed by carrying face)"
            );
        }
        other => panic!("Expected CreateTable, got {:?}", other),
    }
}

/// MS66 Iter002（D5/D6）：表级单列 UNIQUE 指向非 INT 列放开——折叠列标志
/// 既有通道自动覆盖非 INT 列（承载面登记扩展节）。
#[test]
fn test_create_table_table_level_single_column_unique_non_int_maps_to_flag() {
    let sql = "CREATE TABLE t (id INT PRIMARY KEY, name VARCHAR(10), UNIQUE (name))";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = PlanBuilder::new();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::CreateTable(node) => {
            let name = node
                .columns
                .iter()
                .find(|c| c.name == "name")
                .expect("column 'name' must exist");
            assert!(
                name.constraints
                    .iter()
                    .any(|c| matches!(c, ColumnConstraint::Unique)),
                "table-level UNIQUE(name) must map onto the non-INT column: {:?}",
                name.constraints
            );
            assert!(
                node.unique_constraints.is_empty(),
                "single-column UNIQUE folds to the flag, not a composite entry"
            );
        }
        other => panic!("Expected CreateTable, got {other:?}"),
    }
}

// ===========================================================================
// MS29 T8：CREATE TABLE 重复列名计划期拒绝（归一后同名同面）
// ===========================================================================

/// T8（R-S1）：同名重复列计划期点名拒绝——该形态静默建成会导致
/// dump→restore 必触发 MultiplePrimaryKey（调查直证在案）。
#[test]
fn test_create_table_duplicate_column_rejected() {
    let sql = r#"CREATE TABLE dup ("a" INT, "a" STRING)"#;
    let stmts = parse_sql(sql).unwrap();
    let mut builder = PlanBuilder::new();
    let result = builder.build_plan(&stmts[0]);

    match result {
        Err(e) => assert!(
            e.to_string().contains("duplicate column name") && e.to_string().contains("'a'"),
            "重复列名必须点名拒绝，实际: {e}"
        ),
        Ok(plan) => panic!("Expected duplicate column rejection, got {:?}", plan),
    }
}

/// T8（R-S2）：引号大小写归一后同名同拒绝——列名小写归一后重复。
#[test]
fn test_create_table_duplicate_column_case_normalized_rejected() {
    let sql = r#"CREATE TABLE dup ("A" INT, "a" INT)"#;
    let stmts = parse_sql(sql).unwrap();
    let mut builder = PlanBuilder::new();
    let result = builder.build_plan(&stmts[0]);

    match result {
        Err(e) => assert!(
            e.to_string().contains("duplicate column name") && e.to_string().contains("'a'"),
            "归一后同名必须点名拒绝，实际: {e}"
        ),
        Ok(plan) => panic!("Expected duplicate column rejection, got {:?}", plan),
    }
}

/// T8（R-S3）：唯一列名建表零回归抽样（守卫不误伤既有通道）。
#[test]
fn test_create_table_unique_column_names_still_accepted() {
    let sql = r#"CREATE TABLE ok ("a" INT, "b" STRING, "c" INT)"#;
    let stmts = parse_sql(sql).unwrap();
    let mut builder = PlanBuilder::new();
    let result = builder.build_plan(&stmts[0]);

    match result {
        Ok(PhysicalPlan::CreateTable(node)) => {
            assert_eq!(node.columns.len(), 3);
        }
        Err(e) => panic!("Unique column names must stay accepted, got: {e}"),
        other => panic!("Expected CreateTable, got {:?}", other),
    }
}

// ===========================================================================
// MS29 T4：CREATE TABLE 声明期 DEFAULT 类型校验/归一（计划期单元）
// ===========================================================================

/// T4（R-S1）：BOOL 列整数字面量 DEFAULT 计划期点名拒绝。
#[test]
fn test_create_table_default_type_mismatch_rejected_in_plan() {
    let sql = "CREATE TABLE t (b BOOL DEFAULT 1)";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = PlanBuilder::new();
    let result = builder.build_plan(&stmts[0]);

    match result {
        Err(e) => assert!(
            e.to_string().contains("DEFAULT type mismatch")
                && e.to_string().contains('b')
                && e.to_string().contains("BOOL")
                && e.to_string().contains("INT"),
            "声明期 DEFAULT 必须点名列名与期望/实际类型，实际: {e}"
        ),
        Ok(plan) => panic!("Expected DEFAULT type mismatch rejection, got {:?}", plan),
    }
}

/// T4（R-S3）：FLOAT 列整数字面量 DEFAULT 归一为 Float 载荷。
#[test]
fn test_create_table_float_int_default_normalized_in_plan() {
    let sql = "CREATE TABLE t (id INT PRIMARY KEY, score FLOAT DEFAULT 2)";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = PlanBuilder::new();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::CreateTable(node) => {
            let score = node
                .columns
                .iter()
                .find(|c| c.name == "score")
                .expect("score column");
            match score.constraints.first() {
                Some(ColumnConstraint::DefaultValue(v)) => {
                    assert_eq!(
                        v,
                        &rtsql::Value::Float(2.0),
                        "DEFAULT 2 必须归一为 Float(2.0)"
                    );
                }
                other => panic!("Expected DefaultValue constraint, got {:?}", other),
            }
        }
        other => panic!("Expected CreateTable, got {:?}", other),
    }
}

/// T4（R-S7 对照）：DEFAULT NULL 豁免与同型 DEFAULT 载荷不变（零回归）。
#[test]
fn test_create_table_null_and_same_type_defaults_unchanged() {
    let sql =
        "CREATE TABLE t (id INT PRIMARY KEY, b BOOL DEFAULT NULL, name STRING DEFAULT 'anon')";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = PlanBuilder::new();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::CreateTable(node) => {
            let b = node
                .columns
                .iter()
                .find(|c| c.name == "b")
                .expect("b column");
            match b.constraints.first() {
                Some(ColumnConstraint::DefaultValue(v)) => {
                    assert_eq!(v, &rtsql::Value::Null, "DEFAULT NULL 豁免且载荷保持 Null");
                }
                other => panic!("Expected DefaultValue constraint, got {:?}", other),
            }
            let name = node
                .columns
                .iter()
                .find(|c| c.name == "name")
                .expect("name column");
            match name.constraints.first() {
                Some(ColumnConstraint::DefaultValue(v)) => {
                    assert_eq!(
                        v,
                        &rtsql::Value::String("anon".to_string()),
                        "同型 String DEFAULT 原样保持"
                    );
                }
                other => panic!("Expected DefaultValue constraint, got {:?}", other),
            }
        }
        other => panic!("Expected CreateTable, got {:?}", other),
    }
}

// ===========================================================================
// MS24 Iteration 000 (1.5/D2): 子集列清单 INSERT 与 DEFAULT 填充
// ===========================================================================

fn setup_builder_with_defaults() -> PlanBuilder {
    let mut builder = PlanBuilder::new();
    builder.register_table(
        "users",
        vec!["id".into(), "name".into(), "score".into()],
        "id",
    );
    // name 列声明 DEFAULT 'anon'；id/score 无声明
    builder.set_table_defaults(
        "users",
        vec![
            None,
            Some(rtsql::executor::Value::String("anon".to_string())),
            None,
        ],
    );
    builder
}

/// 子集清单（省略 name）计划构造成功且输出恒全宽——省略位填声明 DEFAULT。
#[test]
fn subset_list_plan_fills_declared_default() {
    let sql = "INSERT INTO users (id, score) VALUES (1, 90)";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder_with_defaults();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::Insert(node) => {
            assert_eq!(node.columns, vec!["id", "score"]);
            assert_eq!(node.values[0].len(), 3, "输出恒全宽（表列数）");
            assert_eq!(node.values[0][0], rtsql::executor::Value::Int(1));
            assert_eq!(
                node.values[0][1],
                rtsql::executor::Value::String("anon".to_string()),
                "省略位必须填声明 DEFAULT"
            );
            assert_eq!(node.values[0][2], rtsql::executor::Value::Int(90));
        }
        other => panic!("Expected Insert, got {:?}", other),
    }
}

/// 省略位无声明 DEFAULT 时填 NULL。
#[test]
fn subset_list_plan_fills_null_for_omitted_without_default() {
    let sql = "INSERT INTO users (id) VALUES (2)";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder_with_defaults();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::Insert(node) => {
            assert_eq!(
                node.values[0],
                vec![
                    rtsql::executor::Value::Int(2),
                    rtsql::executor::Value::String("anon".to_string()),
                    rtsql::executor::Value::Null,
                ],
                "无声明 DEFAULT 的省略位必须填 NULL"
            );
        }
        other => panic!("Expected Insert, got {:?}", other),
    }
}

/// VALUES 中的 DEFAULT 关键字等价省略——取该列声明 DEFAULT 或 NULL。
#[test]
fn default_keyword_maps_to_declared_default_or_null() {
    let sql = "INSERT INTO users (id, name, score) VALUES (1, DEFAULT, DEFAULT)";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder_with_defaults();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::Insert(node) => {
            assert_eq!(
                node.values[0],
                vec![
                    rtsql::executor::Value::Int(1),
                    rtsql::executor::Value::String("anon".to_string()),
                    rtsql::executor::Value::Null,
                ],
                "DEFAULT 关键字位必须取声明 DEFAULT（name）/ NULL（score）"
            );
        }
        other => panic!("Expected Insert, got {:?}", other),
    }
}

/// 子集未知列维持计划期点名拒绝（既有意图承接）。
#[test]
fn subset_unknown_column_rejected_at_plan_time() {
    let sql = "INSERT INTO users (id, zz) VALUES (1, 2)";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder_with_defaults();
    let result = builder.build_plan(&stmts[0]);

    match result {
        Err(e) => assert!(
            e.to_string().contains("zz"),
            "未知列必须点名拒绝，实际: {e}"
        ),
        Ok(plan) => panic!("Expected unknown-column rejection, got {:?}", plan),
    }
}

/// 子集重复列维持计划期点名拒绝（既有意图承接）。
#[test]
fn subset_duplicate_column_rejected_at_plan_time() {
    let sql = "INSERT INTO users (id, id) VALUES (1, 2)";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder_with_defaults();
    let result = builder.build_plan(&stmts[0]);

    match result {
        Err(e) => assert!(
            e.to_string().contains("Duplicate"),
            "重复列必须点名拒绝，实际: {e}"
        ),
        Ok(plan) => panic!("Expected duplicate-column rejection, got {:?}", plan),
    }
}

// ===========================================================================
// MS24 Iteration 001 (2.1/D4): ON CONFLICT / REPLACE INTO 计划表示与解析分派
// ===========================================================================

/// users：id INT PK / name STRING（DEFAULT 'anon'）/ score INT 唯一索引列。
fn setup_builder_upsert() -> PlanBuilder {
    let mut builder = PlanBuilder::new();
    builder.register_table(
        "users",
        vec!["id".into(), "name".into(), "score".into()],
        "id",
    );
    builder.set_pk_column_type("users", rtsql::storage::ColumnType::Int);
    builder.set_table_defaults(
        "users",
        vec![
            None,
            Some(rtsql::executor::Value::String("anon".to_string())),
            None,
        ],
    );
    // score 列承载唯一索引（MS66 起为键列清单形态，单列 = 单元素清单）
    builder.set_table_unique_columns("users", vec![vec![2]]);
    builder
}

/// 目标省略 = 全仲裁（PK + 全部唯一索引），动作 DO NOTHING；values 为 D2 全宽行。
#[test]
fn on_conflict_without_target_uses_all_arbiter() {
    let sql = "INSERT INTO users (id, name) VALUES (1, 'Alice') ON CONFLICT DO NOTHING";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder_upsert();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::Upsert(node) => {
            assert_eq!(node.table_name, "users");
            assert!(
                matches!(node.arbiter, rtsql::executor::ConflictArbiter::All),
                "省略目标必须全仲裁，实际: {:?}",
                node.arbiter
            );
            assert!(
                matches!(node.action, rtsql::executor::ConflictAction::DoNothing),
                "实际: {:?}",
                node.action
            );
            assert_eq!(
                node.values[0],
                vec![
                    rtsql::executor::Value::Int(1),
                    rtsql::executor::Value::String("Alice".to_string()),
                    rtsql::executor::Value::Null,
                ],
                "UpsertNode.values 必须是 D2 全宽填充后的行"
            );
        }
        other => panic!("Expected Upsert, got {:?}", other),
    }
}

/// 显式单列目标命中 INT 声明 PK 列 → Column(0)。
#[test]
fn on_conflict_single_pk_target_resolves_column_arbiter() {
    let sql = "INSERT INTO users (id) VALUES (1) ON CONFLICT (id) DO NOTHING";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder_upsert();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::Upsert(node) => assert!(
            matches!(node.arbiter, rtsql::executor::ConflictArbiter::Column(0)),
            "显式 PK 单列目标必须仲裁该列，实际: {:?}",
            node.arbiter
        ),
        other => panic!("Expected Upsert, got {:?}", other),
    }
}

/// 显式单列目标命中唯一索引列 → Column(2)。
#[test]
fn on_conflict_single_unique_target_resolves_column_arbiter() {
    let sql = "INSERT INTO users (id) VALUES (1) ON CONFLICT (score) DO NOTHING";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder_upsert();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::Upsert(node) => assert!(
            matches!(node.arbiter, rtsql::executor::ConflictArbiter::Column(2)),
            "显式唯一列目标必须仲裁该列，实际: {:?}",
            node.arbiter
        ),
        other => panic!("Expected Upsert, got {:?}", other),
    }
}

/// 组合多列目标点名拒绝（引擎无组合唯一约束，SQLite 语义文案）。
#[test]
fn on_conflict_composite_target_rejected() {
    let sql = "INSERT INTO users (id) VALUES (1) ON CONFLICT (id, score) DO NOTHING";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder_upsert();
    let result = builder.build_plan(&stmts[0]);

    match result {
        Err(e) => assert!(
            e.to_string()
                .contains("does not match any PRIMARY KEY or UNIQUE constraint"),
            "组合目标必须点名拒绝，实际: {e}"
        ),
        Ok(plan) => panic!("Expected composite-target rejection, got {:?}", plan),
    }
}

/// 非唯一、非键列目标点名拒绝。
#[test]
fn on_conflict_non_unique_column_target_rejected() {
    let sql = "INSERT INTO users (id) VALUES (1) ON CONFLICT (name) DO NOTHING";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder_upsert();
    let result = builder.build_plan(&stmts[0]);

    match result {
        Err(e) => assert!(
            e.to_string()
                .contains("does not match any PRIMARY KEY or UNIQUE constraint"),
            "非唯一列目标必须点名拒绝，实际: {e}"
        ),
        Ok(plan) => panic!("Expected non-unique-target rejection, got {:?}", plan),
    }
}

/// MS66 Iter000 T3：非 INT 声明 PK 列目标同样可仲裁（统一派生入口为其建立
/// 索引条目，计划注册按声明类型路由）——原「非 INT PK 目标点名拒绝」翻转。
#[test]
fn on_conflict_non_int_pk_target_arbitrable() {
    let mut builder = PlanBuilder::new();
    builder.register_table("kv", vec!["k".into(), "v".into()], "k");
    builder.set_pk_column_type("kv", rtsql::storage::ColumnType::String(100));

    let sql = "INSERT INTO kv (k, v) VALUES ('a', 1) ON CONFLICT (k) DO NOTHING";
    let stmts = parse_sql(sql).unwrap();
    let result = builder.build_plan(&stmts[0]);

    match result {
        Ok(PhysicalPlan::Upsert(node)) => {
            assert!(
                matches!(node.arbiter, rtsql::executor::ConflictArbiter::Column(0)),
                "TEXT PK target must resolve to the column arbiter, got {:?}",
                node.arbiter
            );
        }
        other => panic!("non-INT PK target must be arbitrable, got {other:?}"),
    }
}

/// `ON CONFLICT ON CONSTRAINT <name>` 点名拒绝。
#[test]
fn on_conflict_on_constraint_rejected() {
    let sql = "INSERT INTO users (id) VALUES (1) ON CONFLICT ON CONSTRAINT users_pk DO NOTHING";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder_upsert();
    let result = builder.build_plan(&stmts[0]);

    match result {
        Err(e) => assert!(
            e.to_string().contains("ON CONSTRAINT"),
            "ON CONSTRAINT 必须点名拒绝，实际: {e}"
        ),
        Ok(plan) => panic!("Expected ON CONSTRAINT rejection, got {:?}", plan),
    }
}

/// `DO UPDATE ... WHERE` v1 点名拒绝。
#[test]
fn do_update_where_rejected() {
    let sql =
        "INSERT INTO users (id, name) VALUES (1, 'a') ON CONFLICT (id) DO UPDATE SET name = 'b' WHERE id = 1";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder_upsert();
    let result = builder.build_plan(&stmts[0]);

    match result {
        Err(e) => assert!(
            e.to_string().contains("DO UPDATE WHERE is not supported"),
            "DO UPDATE WHERE 必须点名拒绝，实际: {e}"
        ),
        Ok(plan) => panic!("Expected DO UPDATE WHERE rejection, got {:?}", plan),
    }
}

/// MySQL `ON DUPLICATE KEY UPDATE` 点名拒绝。
#[test]
fn on_duplicate_key_update_rejected() {
    let sql = "INSERT INTO users (id, name) VALUES (1, 'a') ON DUPLICATE KEY UPDATE name = 'b'";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder_upsert();
    let result = builder.build_plan(&stmts[0]);

    match result {
        Err(e) => assert!(
            e.to_string()
                .contains("ON DUPLICATE KEY UPDATE is not supported"),
            "ON DUPLICATE KEY UPDATE 必须点名拒绝，实际: {e}"
        ),
        Ok(plan) => panic!("Expected ON DUPLICATE KEY UPDATE rejection, got {:?}", plan),
    }
}

/// `REPLACE INTO` 与 `ON CONFLICT` 并存点名拒绝。
#[test]
fn replace_into_with_on_conflict_rejected() {
    let sql = "REPLACE INTO users (id) VALUES (1) ON CONFLICT DO NOTHING";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder_upsert();
    let result = builder.build_plan(&stmts[0]);

    match result {
        Err(e) => assert!(
            e.to_string().contains("REPLACE INTO"),
            "REPLACE INTO 与 ON CONFLICT 并存必须点名拒绝，实际: {e}"
        ),
        Ok(plan) => panic!("Expected replace_into+on rejection, got {:?}", plan),
    }
}

/// `REPLACE INTO` 映射为全仲裁 + Replace 动作。
#[test]
fn replace_into_maps_to_all_arbiter_replace_action() {
    let sql = "REPLACE INTO users (id, name) VALUES (1, 'Alice')";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder_upsert();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::Upsert(node) => {
            assert!(
                matches!(node.arbiter, rtsql::executor::ConflictArbiter::All),
                "REPLACE INTO 仲裁全部约束，实际: {:?}",
                node.arbiter
            );
            assert!(
                matches!(node.action, rtsql::executor::ConflictAction::Replace),
                "实际: {:?}",
                node.action
            );
        }
        other => panic!("Expected Upsert, got {:?}", other),
    }
}

/// DO UPDATE 赋值三形态：字面量 / `excluded.col`（新行值）/ 裸列名（旧行值）。
#[test]
fn do_update_assignment_three_forms() {
    let sql = "INSERT INTO users (id, name, score) VALUES (1, 'new', 5) \
               ON CONFLICT (id) DO UPDATE SET name = 'lit', score = excluded.score";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder_upsert();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::Upsert(node) => match node.action {
            rtsql::executor::ConflictAction::DoUpdate(assignments) => {
                assert_eq!(assignments.len(), 2, "多列赋值必须逐项承载");
                assert_eq!(assignments[0].column, 1);
                assert!(
                    matches!(
                        assignments[0].expr,
                        rtsql::executor::UpsertValueExpr::Literal(_)
                    ),
                    "字面量赋值形态，实际: {:?}",
                    assignments[0].expr
                );
                assert_eq!(assignments[1].column, 2);
                assert!(
                    matches!(
                        assignments[1].expr,
                        rtsql::executor::UpsertValueExpr::Excluded(2)
                    ),
                    "excluded.col 必须解析为待插行值位，实际: {:?}",
                    assignments[1].expr
                );
            }
            other => panic!("Expected DoUpdate, got {:?}", other),
        },
        other => panic!("Expected Upsert, got {:?}", other),
    }
}

/// DO UPDATE 裸列名引用解析为旧行值位（`Old`）。
#[test]
fn do_update_bare_column_is_old_row_reference() {
    let sql =
        "INSERT INTO users (id, score) VALUES (1, 5) ON CONFLICT (id) DO UPDATE SET score = score";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder_upsert();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::Upsert(node) => match node.action {
            rtsql::executor::ConflictAction::DoUpdate(assignments) => {
                assert!(
                    matches!(
                        assignments[0].expr,
                        rtsql::executor::UpsertValueExpr::Old(2)
                    ),
                    "裸列名必须解析为旧行值位，实际: {:?}",
                    assignments[0].expr
                );
            }
            other => panic!("Expected DoUpdate, got {:?}", other),
        },
        other => panic!("Expected Upsert, got {:?}", other),
    }
}

/// DO UPDATE 的 `DEFAULT` 关键字在计划期字面化为该列声明 DEFAULT。
#[test]
fn do_update_default_keyword_literalized() {
    let sql = "INSERT INTO users (id) VALUES (1) ON CONFLICT (id) DO UPDATE SET name = DEFAULT";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder_upsert();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::Upsert(node) => match node.action {
            rtsql::executor::ConflictAction::DoUpdate(assignments) => {
                assert_eq!(assignments[0].column, 1);
                match &assignments[0].expr {
                    rtsql::executor::UpsertValueExpr::Literal(v) => assert_eq!(
                        v,
                        &rtsql::executor::Value::String("anon".to_string()),
                        "DEFAULT 必须字面化为该列声明默认值"
                    ),
                    other => panic!("Expected Literal, got {:?}", other),
                }
            }
            other => panic!("Expected DoUpdate, got {:?}", other),
        },
        other => panic!("Expected Upsert, got {:?}", other),
    }
}

/// 无声明 DEFAULT 的列在 DO UPDATE 中字面化为 NULL。
#[test]
fn do_update_default_keyword_without_declared_default_is_null() {
    let sql = "INSERT INTO users (id) VALUES (1) ON CONFLICT (id) DO UPDATE SET score = DEFAULT";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder_upsert();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::Upsert(node) => match node.action {
            rtsql::executor::ConflictAction::DoUpdate(assignments) => match &assignments[0].expr {
                rtsql::executor::UpsertValueExpr::Literal(v) => {
                    assert_eq!(v, &rtsql::executor::Value::Null)
                }
                other => panic!("Expected Literal, got {:?}", other),
            },
            other => panic!("Expected DoUpdate, got {:?}", other),
        },
        other => panic!("Expected Upsert, got {:?}", other),
    }
}

/// 算术赋值表达式点名拒绝。
#[test]
fn do_update_arithmetic_expression_rejected() {
    let sql = "INSERT INTO users (id) VALUES (1) ON CONFLICT (id) DO UPDATE SET score = score + 1";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder_upsert();
    let result = builder.build_plan(&stmts[0]);

    match result {
        Err(e) => assert!(
            e.to_string().contains("score"),
            "算术赋值必须点名拒绝并带出列名，实际: {e}"
        ),
        Ok(plan) => panic!("Expected arithmetic-assignment rejection, got {:?}", plan),
    }
}

/// 函数赋值表达式点名拒绝。
#[test]
fn do_update_function_expression_rejected() {
    let sql = "INSERT INTO users (id) VALUES (1) ON CONFLICT (id) DO UPDATE SET name = upper(name)";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder_upsert();
    let result = builder.build_plan(&stmts[0]);

    match result {
        Err(e) => assert!(
            e.to_string().contains("name"),
            "函数赋值必须点名拒绝并带出列名，实际: {e}"
        ),
        Ok(plan) => panic!("Expected function-assignment rejection, got {:?}", plan),
    }
}

/// DO UPDATE 未知赋值列沿用既有 ColumnNotFound 面。
#[test]
fn do_update_unknown_column_rejected() {
    let sql = "INSERT INTO users (id) VALUES (1) ON CONFLICT (id) DO UPDATE SET zz = 'x'";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder_upsert();
    let result = builder.build_plan(&stmts[0]);

    match result {
        Err(e) => assert!(
            e.to_string().contains("zz"),
            "未知赋值列必须点名拒绝，实际: {e}"
        ),
        Ok(plan) => panic!(
            "Expected unknown-assignment-column rejection, got {:?}",
            plan
        ),
    }
}

/// DO UPDATE 复合左值（`t.col = ...`）点名拒绝。
#[test]
fn do_update_compound_lhs_rejected() {
    let sql = "INSERT INTO users (id) VALUES (1) ON CONFLICT (id) DO UPDATE SET users.name = 'x'";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder_upsert();
    let result = builder.build_plan(&stmts[0]);

    match result {
        Err(e) => assert!(
            e.to_string().contains("name"),
            "复合左值必须点名拒绝，实际: {e}"
        ),
        Ok(plan) => panic!("Expected compound-LHS rejection, got {:?}", plan),
    }
}

// ===========================================================================
// MS19 Iteration 001 — 错误可操作化（R2：计划错误携带能力名）
// ===========================================================================

/// R2-S1：不支持语句点名能力——MERGE 走顶层 catch-all，报错含语句关键字。
#[test]
fn unsupported_statement_names_capability() {
    let sql = "MERGE INTO users USING users ON users.id = users.id \
               WHEN MATCHED THEN UPDATE SET name = 'x'";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder();
    let result = builder.build_plan(&stmts[0]);

    match result {
        Err(e) => {
            let msg = e.to_string();
            assert!(
                msg.starts_with("Unsupported statement type: MERGE"),
                "不支持语句必须点名能力，实际: {msg}"
            );
        }
        Ok(plan) => panic!("Expected UnsupportedStatement rejection, got {:?}", plan),
    }
}

/// R2-S1 补充：非 Table 的 DROP 走语句类别臂，报错含 `DROP <对象>`。
/// （MS21 Iter005 校准：DROP VIEW 随 `sql-views` R2 转正为支持语句，
/// 校准主体改为仍不支持的 DROP ROLE——意图不变：点名对象类型。）
#[test]
fn unsupported_statement_names_drop_object_type() {
    let sql = "DROP ROLE someone";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder();
    let result = builder.build_plan(&stmts[0]);

    match result {
        Err(e) => {
            let msg = e.to_string();
            assert!(
                msg.starts_with("Unsupported statement type: DROP ROLE"),
                "非 Table 的 DROP 必须点名对象类型，实际: {msg}"
            );
        }
        Ok(plan) => panic!("Expected UnsupportedStatement rejection, got {:?}", plan),
    }
}

/// R2-S2：不支持表达式点名能力——列间取模（算术算子臂）点名能力名。
#[test]
fn unsupported_expression_names_capability() {
    let sql = "SELECT id % name FROM users";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder();
    let result = builder.build_plan(&stmts[0]);

    match result {
        Err(e) => {
            let msg = e.to_string();
            assert!(
                msg.starts_with("Unsupported expression type: "),
                "不支持表达式必须点名能力，实际: {msg}"
            );
            assert!(
                msg.len() > "Unsupported expression type: ".len(),
                "点名内容不得为空，实际: {msg}"
            );
        }
        Ok(plan) => panic!("Expected UnsupportedExpression rejection, got {:?}", plan),
    }
}

/// R2-S3 / R4-S2：既有点名拒绝变体文案逐字节不变（IN 子查询 JOIN、会话外
/// 事务语句）——本变更只补两个 Unsupported* 变体的能力名。MS63：列级 CHECK
/// 已改为声明接受（见 `test_create_table_column_check_accepted`），不再属于
/// 本拒绝文案矩阵。MS65 Iter001（D5）：FOREIGN KEY 同面翻转——整体拒绝文案
/// 退役，声明矩阵逐条点名（父表缺失面由上两用例见证），亦不再属于本矩阵。
#[test]
fn explicit_rejection_messages_unchanged() {
    for (sql, expected) in [
        ("BEGIN", "transaction statements (BEGIN/COMMIT/ROLLBACK) are only supported in an rtsql CLI session"),
    ] {
        let stmts = parse_sql(sql).unwrap();
        let mut builder = PlanBuilder::new();
        match builder.build_plan(&stmts[0]) {
            Err(e) => assert_eq!(e.to_string(), expected, "{sql}"),
            Ok(plan) => panic!("{sql}: expected rejection, got {:?}", plan),
        }
    }

    // IN 子查询含 JOIN 的诚实拒绝（ISS02 既有文案）
    let sql = "SELECT o.x FROM o WHERE o.x IN (SELECT r.a FROM r JOIN s ON r.a = s.b)";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = PlanBuilder::new();
    builder.register_table("o", vec!["x".into()], "x");
    builder.register_table("r", vec!["a".into()], "a");
    builder.register_table("s", vec!["b".into()], "b");
    match builder.build_plan(&stmts[0]) {
        Err(e) => assert_eq!(e.to_string(), "IN subquery with JOIN is not supported"),
        Ok(plan) => panic!("{sql}: expected rejection, got {:?}", plan),
    }
}

// ===========================================================================
// MS19 Iteration 002 — 列解析静默面收口（T4：投影严格解析 + 别名表头）
// ===========================================================================

/// R6-S1：纯列路径的未知裸列 SHALL 计划期点名拒绝（现状静默回落 identity，
/// 返回全列全数据）。
#[test]
fn unknown_projection_column_rejected() {
    let sql = "SELECT nosuchcol FROM users";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder();
    match builder.build_plan(&stmts[0]) {
        Err(e) => {
            let msg = e.to_string();
            assert!(msg.contains("nosuchcol"), "拒绝必须点名未知列，实际: {msg}");
        }
        Ok(plan) => panic!("Expected unknown projection column rejection, got {plan:?}"),
    }
}

/// R6-S2：已知列 + 未知列混合 SHALL 整体点名拒绝（不得只解析出已知子集）。
#[test]
fn mixed_known_unknown_rejected() {
    let sql = "SELECT id, nosuchcol FROM users";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder();
    match builder.build_plan(&stmts[0]) {
        Err(e) => {
            let msg = e.to_string();
            assert!(
                msg.contains("nosuchcol"),
                "混合清单必须点名未知列，实际: {msg}"
            );
        }
        Ok(plan) => panic!("Expected mixed projection rejection, got {plan:?}"),
    }
}

/// R6-S3：两段限定名的未知列 SHALL 点名拒绝。
#[test]
fn unknown_qualified_column_rejected() {
    let sql = "SELECT users.nosuchcol FROM users";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder();
    match builder.build_plan(&stmts[0]) {
        Err(e) => {
            let msg = e.to_string();
            assert!(
                msg.contains("nosuchcol"),
                "限定名必须点名未知列，实际: {msg}"
            );
        }
        Ok(plan) => panic!("Expected unknown qualified column rejection, got {plan:?}"),
    }
}

/// R6-S4：可解析投影形态逐字节零回归——通配符恒等、子集、重排、重复列、
/// 有效限定名各自的 DataScan 投影索引形状。
#[test]
fn resolvable_projection_shapes_unchanged() {
    for (sql, expected) in [
        ("SELECT * FROM users", vec![]),
        ("SELECT id FROM users", vec![0]),
        ("SELECT name FROM users", vec![1]),
        ("SELECT name, id FROM users", vec![1, 0]),
        ("SELECT id, id FROM users", vec![0, 0]),
        ("SELECT users.id, name FROM users", vec![0, 1]),
        ("SELECT ID, Name FROM users", vec![0, 1]),
    ] {
        let stmts = parse_sql(sql).unwrap();
        let mut builder = setup_builder();
        match builder
            .build_plan(&stmts[0])
            .unwrap_or_else(|e| panic!("{sql}: {e}"))
        {
            PhysicalPlan::DataScan(node) => assert_eq!(node.projection, expected, "{sql}"),
            other => panic!("{sql}: expected DataScan, got {other:?}"),
        }
    }
}

/// R7-S1：纯非聚合查询的 `col AS alias` SHALL 走既有顶层 Projection 通路，
/// 表头 = 别名（现状别名被当基列名解析、静默退化为全 schema 恒等）。
#[test]
fn alias_header_plan_shape() {
    let sql = "SELECT name AS n FROM users";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder();
    match builder.build_plan(&stmts[0]) {
        Ok(PhysicalPlan::Projection(node)) => {
            assert_eq!(node.columns, vec!["n"], "表头必须是别名");
            assert_eq!(node.items.len(), 1);
            assert_eq!(node.items[0].name, "n");
        }
        Ok(other) => panic!("Expected Projection for aliased column, got {other:?}"),
        Err(e) => panic!("Expected aliased column to plan, got error: {e}"),
    }
}

/// R7-S2：未知列的别名项 SHALL 点名拒绝该列。
#[test]
fn unknown_alias_column_rejected() {
    let sql = "SELECT nosuchcol AS x FROM users";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder();
    match builder.build_plan(&stmts[0]) {
        Err(e) => {
            let msg = e.to_string();
            assert!(msg.contains("nosuchcol"), "必须点名未知列，实际: {msg}");
        }
        Ok(plan) => panic!("Expected unknown alias column rejection, got {plan:?}"),
    }
}

// ===========================================================================
// MS19 Iteration 002 — 列解析静默面收口（T5：列缺失重分类 ColumnNotFound）
// ===========================================================================

/// R8-S1：WHERE 谓词列缺失 SHALL 走 `ColumnNotFound`（文案 `Column not found:
/// {col}`、PG 42703），与多表搜索臂同模（现状被建模为 `ParseError` / 42601）。
#[test]
fn where_column_missing_column_not_found() {
    let sql = "SELECT id FROM users WHERE nosuch = 1";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder();
    match builder.build_plan(&stmts[0]) {
        Err(e) => assert_eq!(e.to_string(), "Column not found: nosuch"),
        Ok(plan) => panic!("Expected ColumnNotFound, got {plan:?}"),
    }
}

/// R8-S2：值表达式参数列缺失同模重分类。
#[test]
fn expression_arg_column_missing() {
    let sql = "SELECT abs(nosuch) FROM users";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder();
    match builder.build_plan(&stmts[0]) {
        Err(e) => assert_eq!(e.to_string(), "Column not found: nosuch"),
        Ok(plan) => panic!("Expected ColumnNotFound, got {plan:?}"),
    }
}

/// R8-S3：JOIN ON 条件列缺失的既有 `ColumnNotFound` 路径零回归（NLJ 布局臂）。
#[test]
fn join_layout_zero_regression() {
    let sql = "SELECT o.x FROM o JOIN r ON o.nosuch = r.a";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = PlanBuilder::new();
    builder.register_table("o", vec!["x".into()], "x");
    builder.register_table("r", vec!["a".into()], "a");
    match builder.build_plan(&stmts[0]) {
        Err(e) => assert_eq!(e.to_string(), "Column not found: nosuch"),
        Ok(plan) => panic!("Expected ColumnNotFound, got {plan:?}"),
    }
}

// ===========================================================================
// MS19 Iteration 002 — 列解析静默面收口（T6：ORDER BY 键计划期校验）
// ===========================================================================

/// R9-S1：不可解析的排序键 SHALL 计划期点名拒绝（单键与混合键两形态；现状
/// 静默跳过该键、不排序不报错）。
#[test]
fn unknown_order_by_key_rejected() {
    for sql in [
        "SELECT id FROM users ORDER BY nosuch",
        "SELECT id FROM users ORDER BY nosuch, name DESC",
    ] {
        let stmts = parse_sql(sql).unwrap();
        let mut builder = setup_builder();
        match builder.build_plan(&stmts[0]) {
            Err(e) => {
                let msg = e.to_string();
                assert!(msg.contains("nosuch"), "{sql}: 必须点名排序键，实际: {msg}");
            }
            Ok(plan) => panic!("{sql}: Expected unknown ORDER BY key rejection, got {plan:?}"),
        }
    }
}

/// R9-S2：既有可达排序形态的 Sort 节点形状零回归——基础列排序键、表达式查询
/// 的基础列排序键（输入全形状，键不在投影内）、聚合投影名排序键。
#[test]
fn reachable_order_by_shapes_unchanged() {
    // (sql, 期望 order_by, 期望 columns, 期望 projection)
    for (sql, order_by, columns, projection) in [
        (
            "SELECT id FROM users ORDER BY name DESC",
            vec![("name".to_string(), false)],
            vec!["id".to_string(), "name".to_string()],
            vec![0usize],
        ),
        (
            "SELECT id + 1 AS d FROM users ORDER BY name DESC",
            vec![("name".to_string(), false)],
            vec!["id".to_string(), "name".to_string()],
            vec![],
        ),
        (
            "SELECT name, COUNT(*) FROM users GROUP BY name ORDER BY count_star",
            vec![("count_star".to_string(), true)],
            vec!["name".to_string(), "count_star".to_string()],
            vec![],
        ),
    ] {
        let stmts = parse_sql(sql).unwrap();
        let mut builder = setup_builder();
        let plan = builder
            .build_plan(&stmts[0])
            .unwrap_or_else(|e| panic!("{sql}: {e}"));
        // 表达式查询的顶层 Projection 包在 Sort 之外（别名表头由 Projection
        // 拥有，排序键仍是全形状输入的基础列）——比对 Sort 节点本身。
        let node = match plan {
            PhysicalPlan::Sort(node) => node,
            PhysicalPlan::Projection(proj) => match *proj.input {
                PhysicalPlan::Sort(node) => node,
                other => panic!("{sql}: expected Sort under Projection, got {other:?}"),
            },
            other => panic!("{sql}: expected Sort, got {other:?}"),
        };
        let actual_order_by: Vec<(String, bool)> = node
            .order_by
            .iter()
            .map(|o| (o.column.clone(), o.asc))
            .collect();
        assert_eq!(actual_order_by, order_by, "{sql}");
        assert_eq!(node.columns, columns, "{sql}");
        assert_eq!(node.projection, projection, "{sql}");
    }
}

// ============================================================================
// MS25 Iteration 004 / Cycle 002 (T12/T13) — 聚合参数解析与限定通配点名
// ============================================================================

/// T12-S3：单表面未知聚合参数 → `ColumnNotFound` 点名（静默 0 终止）。
///
/// RED（Cycle 002 前实测）：`SELECT count(nosuch) FROM users` 返回
/// `{"columns":["count_nosuch"],"rows":[[0]]}` exit 0——单表面参数恒 `None`，
/// 执行器名字查找落空后 `extract_value` 静默 `Value::Null`，COUNT 计 0。
#[test]
fn unknown_agg_arg_single_table_rejected() {
    let stmts = parse_sql("SELECT count(nosuch) FROM users").unwrap();
    let mut builder = setup_builder();
    let result = builder.build_plan(&stmts[0]);

    match result {
        Err(e) => {
            let msg = e.to_string();
            assert!(
                msg.contains("Column not found") && msg.contains("nosuch"),
                "单表面未知聚合参数必须点名，实际: {msg}"
            );
        }
        Ok(plan) => panic!("Expected ColumnNotFound rejection, got {:?}", plan),
    }
}

/// T12-S4：聚合参数引用 SELECT 输出别名 → `ColumnNotFound` 点名（别名不作列解析）。
///
/// RED（Cycle 002 前实测）：`SELECT upper(name) AS u, count(u) FROM users GROUP BY u`
/// 的 `count(u)` 全组为 0（"u" 非输入列，名字查找落空静默 NULL）。
#[test]
fn alias_agg_arg_rejected() {
    let stmts = parse_sql("SELECT upper(name) AS u, count(u) FROM users GROUP BY u").unwrap();
    let mut builder = setup_builder();
    let result = builder.build_plan(&stmts[0]);

    match result {
        Err(e) => {
            let msg = e.to_string();
            assert!(
                msg.contains("Column not found") && msg.contains('u'),
                "聚合参数引用输出别名必须按列缺失点名，实际: {msg}"
            );
        }
        Ok(plan) => panic!("Expected ColumnNotFound rejection, got {:?}", plan),
    }
}

/// T13-S1：限定通配 `t.*` 三基座拒绝文案点名能力（泛化 `SELECT ITEM` 终止）。
///
/// RED（Cycle 002 前实测）：单表面与 JOIN 基座均报
/// `Unsupported statement type: SELECT ITEM`——兜底臂未点名实际能力。
#[test]
fn qualified_wildcard_capability_named() {
    for sql in [
        "SELECT users.* FROM users",
        "SELECT users.* FROM users JOIN orders ON users.id = orders.user_id",
    ] {
        let stmts = parse_sql(sql).unwrap();
        let mut builder = PlanBuilder::new();
        builder.register_table("users", vec!["id".into(), "name".into()], "id");
        builder.register_table("orders", vec!["id".into(), "user_id".into()], "id");
        let result = builder.build_plan(&stmts[0]);

        match result {
            Err(e) => {
                let msg = e.to_string();
                assert!(
                    msg.starts_with("Unsupported statement type: QUALIFIED WILDCARD"),
                    "限定通配必须点名能力，实际: {msg}（{sql}）"
                );
            }
            Ok(plan) => panic!("Expected rejection for {sql}, got {:?}", plan),
        }
    }
}

// ===========================================================================
// change 2026-10-03-practical-core-gaps Iteration 001（T4）：聚合嵌入表达式项
// 的计划形状——表达式项经条件 Projection 包装在聚合输出行上求值。
// ===========================================================================

#[test]
fn aggregate_embedded_expression_uses_projection_wrap() {
    let sql = "SELECT MAX(id)+1 FROM users";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::Projection(node) => {
            assert_eq!(
                node.items.len(),
                1,
                "包装 Projection 须按 SELECT 清单出 1 项"
            );
            assert_eq!(
                node.items[0].name, "MAX(id) + 1",
                "输出名 = 表达式 Display 文本"
            );
            match node.input.as_ref() {
                PhysicalPlan::Aggregate(agg) => {
                    assert_eq!(agg.aggregates.len(), 1, "MAX(id) 注册为聚合输出列");
                    assert_eq!(agg.output_columns, vec!["max_id".to_string()]);
                }
                other => panic!("Expected Aggregate under wrap Projection, got {:?}", other),
            }
        }
        other => panic!(
            "Expected Projection wrap for embedded aggregate, got {:?}",
            other
        ),
    }
}

#[test]
fn aggregate_constant_mixing_plan_shape() {
    let sql = "SELECT MAX(id), 1 FROM users";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::Projection(node) => {
            let names: Vec<&str> = node.items.iter().map(|i| i.name.as_str()).collect();
            assert_eq!(names, vec!["max_id", "1"], "输出名 = 聚合结果名 + 常量文本");
        }
        other => panic!(
            "Expected Projection wrap for constant mixing, got {:?}",
            other
        ),
    }
}

#[test]
fn aggregate_embedded_expression_alias_names_output() {
    let sql = "SELECT MAX(id)+1 AS next_id FROM users";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = setup_builder();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::Projection(node) => {
            assert_eq!(node.items[0].name, "next_id", "输出名 = 别名优先");
        }
        other => panic!("Expected Projection wrap, got {:?}", other),
    }
}

// ===========================================================================
// change 2026-10-03-practical-core-gaps T8：UPDATE SET 多列赋值与值表达式
// 右值——计划面路由：字面量 Literal 语义逐字节保留；列引用 / 算术 / CAST /
// CASE / 标量函数经既有值表达式内核编译为 Expression（执行器对旧行快照求
// 值）；子查询与聚合计划期点名拒绝。
// ===========================================================================

fn update_expr_builder() -> PlanBuilder {
    let mut builder = PlanBuilder::new();
    builder.register_table("t", vec!["id".into(), "v".into(), "name".into()], "id");
    builder
}

fn build_update_plan(sql: &str) -> rtsql::executor::PhysicalPlan {
    let stmts = parse_sql(sql).unwrap();
    let mut builder = update_expr_builder();
    builder.build_plan(&stmts[0]).unwrap()
}

use rtsql::executor::{UpdateNode, UpdateValue};

/// 多列赋值计划面可达（修复前：MULTI-COLUMN UPDATE 拒绝）。
#[test]
fn update_multi_column_assignments_plan() {
    let plan = build_update_plan("UPDATE t SET v = 5, name = 'bob' WHERE id = 1");
    match plan {
        PhysicalPlan::Update(node) => {
            assert_eq!(node.table_name, "t");
            assert_eq!(node.assignments.len(), 2);
            assert_eq!(node.assignments[0].column, "v");
            assert_eq!(
                node.assignments[0].value,
                UpdateValue::Literal(rtsql::Value::Int(5))
            );
            assert_eq!(node.assignments[1].column, "name");
            assert_eq!(
                node.assignments[1].value,
                UpdateValue::Literal(rtsql::Value::String("bob".to_string()))
            );
        }
        other => panic!("Expected Update plan, got {:?}", other),
    }
}

/// 列引用右值编译为表达式（对旧行快照求值；修复前：Unsupported value type）。
#[test]
fn update_column_reference_expression_plan() {
    let plan = build_update_plan("UPDATE t SET v = v + 1 WHERE id = 1");
    match plan {
        PhysicalPlan::Update(node) => {
            assert_eq!(node.assignments.len(), 1);
            assert_eq!(node.assignments[0].column, "v");
            assert!(matches!(
                node.assignments[0].value,
                UpdateValue::Expression(_)
            ));
        }
        other => panic!("Expected Update plan, got {:?}", other),
    }
}

/// 算术 / CAST / CASE / 标量函数右值经既有值表达式内核编译。
#[test]
fn update_expression_forms_plan() {
    for sql in [
        "UPDATE t SET v = 1 + 2 WHERE id = 1",
        "UPDATE t SET v = CAST('42' AS INTEGER) WHERE id = 1",
        "UPDATE t SET v = CASE WHEN v = 1 THEN 2 ELSE 3 END WHERE id = 1",
        "UPDATE t SET name = upper('ada') WHERE id = 1",
        "UPDATE t SET v = COALESCE(v, 0) WHERE id = 1",
    ] {
        let plan = build_update_plan(sql);
        match plan {
            PhysicalPlan::Update(node) => {
                assert_eq!(node.assignments.len(), 1, "{sql}");
                assert!(
                    matches!(node.assignments[0].value, UpdateValue::Expression(_)),
                    "{sql} 右值必须编译为表达式"
                );
            }
            other => panic!("{sql}: expected Update plan, got {:?}", other),
        }
    }
}

/// 右值表达式中的未知列计划期 `ColumnNotFound` 点名。
#[test]
fn update_unknown_column_in_expression_rejected() {
    let stmts = parse_sql("UPDATE t SET v = nosuch + 1 WHERE id = 1").unwrap();
    let mut builder = update_expr_builder();
    let err = builder.build_plan(&stmts[0]).unwrap_err();
    assert!(
        err.to_string().contains("nosuch"),
        "未知列必须点名，实际: {err}"
    );
}

/// 子查询右值计划期点名拒绝（UPDATE 无子查询边界保持，错误携能力名）。
#[test]
fn update_subquery_rejected() {
    let stmts = parse_sql("UPDATE t SET v = (SELECT MAX(id) FROM t) WHERE id = 1").unwrap();
    let mut builder = update_expr_builder();
    let err = builder.build_plan(&stmts[0]).unwrap_err();
    assert!(
        err.to_string().contains("UPDATE SUBQUERY"),
        "子查询右值必须点名拒绝，实际: {err}"
    );
}

/// 聚合右值计划期点名拒绝（与 WHERE 聚合同通道，错误携能力名）。
#[test]
fn update_aggregate_rejected() {
    let stmts = parse_sql("UPDATE t SET v = MAX(v) WHERE id = 1").unwrap();
    let mut builder = update_expr_builder();
    let err = builder.build_plan(&stmts[0]).unwrap_err();
    assert!(
        err.to_string().contains("MAX"),
        "聚合右值必须点名拒绝，实际: {err}"
    );
}

/// 字面量臂语义逐字节保留：Value / TypedString 日期解析 / NULL 标识符。
#[test]
fn update_literal_semantics_preserved() {
    let plan = build_update_plan("UPDATE t SET v = 5 WHERE id = 1");
    match plan {
        PhysicalPlan::Update(UpdateNode { assignments, .. }) => {
            assert_eq!(assignments.len(), 1);
            assert_eq!(
                assignments[0].value,
                UpdateValue::Literal(rtsql::Value::Int(5))
            );
        }
        other => panic!("Expected Update plan, got {:?}", other),
    }

    let plan = build_update_plan("UPDATE t SET v = DATE '2024-01-01' WHERE id = 1");
    match plan {
        PhysicalPlan::Update(UpdateNode { assignments, .. }) => {
            assert!(
                matches!(
                    assignments[0].value,
                    UpdateValue::Literal(rtsql::Value::Date(_))
                ),
                "TypedString 日期字面量必须在计划期解析为 Date 字面量"
            );
        }
        other => panic!("Expected Update plan, got {:?}", other),
    }

    let plan = build_update_plan("UPDATE t SET v = NULL WHERE id = 1");
    match plan {
        PhysicalPlan::Update(UpdateNode { assignments, .. }) => {
            assert_eq!(
                assignments[0].value,
                UpdateValue::Literal(rtsql::Value::Null)
            );
        }
        other => panic!("Expected Update plan, got {:?}", other),
    }
}

// ===========================================================================
// MS61 Iteration 000 T2（R2/R3，ISS51）：SERIAL 与 GENERATED … AS IDENTITY
// 建表声明计划期点名拒绝。病灶：SERIAL 落 String 兜底、IDENTITY 被静默
// 忽略——「建表成功但声明永不生效」。修复前 RED：两形态建表均成功。
// ===========================================================================

/// MS61 T2（R2-S4）：SERIAL 列类型计划期点名拒绝，不落 String 兜底；
/// 未知 Custom 类型名的 String 兜底保持可达（Preserve 回归见证）。
#[test]
fn serial_column_type_is_named_rejected() {
    let sql = "CREATE TABLE s (id SERIAL, b TEXT)";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = PlanBuilder::new();
    let result = builder.build_plan(&stmts[0]);

    match result {
        Err(e) => assert!(
            e.to_string().contains("SERIAL"),
            "SERIAL 列类型必须点名拒绝，实际: {e}"
        ),
        Ok(plan) => panic!("Expected SERIAL rejection, got {:?}", plan),
    }

    // Preserve：未知 Custom 类型名仍走 String 兜底（不误伤）。
    let sql = "CREATE TABLE u (x FOOBAR)";
    let stmts = parse_sql(sql).unwrap();
    let mut builder = PlanBuilder::new();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::CreateTable(node) => {
            assert_eq!(node.table_name, "u");
            assert_eq!(node.columns[0].data_type, ColumnType::String);
        }
        other => panic!("Expected CreateTable, got {:?}", other),
    }
}

/// MS61 T2（R3-S5/S6）：GENERATED ALWAYS/BY DEFAULT AS IDENTITY 计划期
/// 点名拒绝（能力名进 Unsupported constraint 文案），不被静默忽略。
#[test]
fn generated_identity_is_named_rejected() {
    for (ddl, capability) in [
        (
            "CREATE TABLE s (id INT GENERATED ALWAYS AS IDENTITY, v TEXT)",
            "GENERATED ALWAYS AS IDENTITY",
        ),
        (
            "CREATE TABLE s (id INT GENERATED BY DEFAULT AS IDENTITY, v TEXT)",
            "GENERATED BY DEFAULT AS IDENTITY",
        ),
    ] {
        let stmts = parse_sql(ddl).unwrap();
        let mut builder = PlanBuilder::new();
        let result = builder.build_plan(&stmts[0]);

        match result {
            Err(e) => assert!(
                e.to_string().contains(capability),
                "{capability} 必须点名拒绝，实际: {e}"
            ),
            Ok(plan) => panic!("Expected IDENTITY rejection for {capability}, got {:?}", plan),
        }
    }
}

/// MS61 Iteration 000 T3（R4-S7/S8，ISS52）：CREATE TEMP[ORARY] TABLE 计划期
/// 点名拒绝——执行器无临时表语义，静默建普通表即「TEMP 声明被丢弃且持久化」。
/// 修复前 RED：两形态均建普通表成功。无修饰 CREATE TABLE 对照保持可达。
#[test]
fn create_temp_table_is_named_rejected() {
    for ddl in ["CREATE TEMP TABLE tmp (a INT)", "CREATE TEMPORARY TABLE tmp (a INT)"] {
        let stmts = parse_sql(ddl).unwrap();
        let mut builder = PlanBuilder::new();
        let result = builder.build_plan(&stmts[0]);

        match result {
            Err(e) => assert!(
                e.to_string().contains("TEMPORARY TABLE"),
                "{ddl} 必须点名拒绝，实际: {e}"
            ),
            Ok(plan) => panic!("Expected TEMPORARY TABLE rejection for {ddl}, got {:?}", plan),
        }
    }

    // 对照：无修饰 CREATE TABLE 不受检查波及。
    let stmts = parse_sql("CREATE TABLE tmp (a INT)").unwrap();
    let mut builder = PlanBuilder::new();
    let plan = builder.build_plan(&stmts[0]).unwrap();

    match plan {
        PhysicalPlan::CreateTable(node) => assert_eq!(node.table_name, "tmp"),
        other => panic!("Expected CreateTable, got {:?}", other),
    }
}

// ===========================================================================
// MS61 Iteration 005 T9（R14/S28，ISS55）：GENERATED … AS (expr) 计算列族
// 建表声明计划期点名拒绝。病灶：STORED/AS 简写形态被静默忽略（建表成功但
// 声明永不生效），VIRTUAL/裸 (expr) 形态经 Always 臂误报 IDENTITY 文案。
// 判别字段 generation_expr：sqlparser 0.44 下 Always 同时承载 IDENTITY
// （无表达式）与 VIRTUAL/裸计算列（有表达式）。修复前 RED：STORED/简写
// 建表成功，VIRTUAL/裸报 IDENTITY 文案。
// ===========================================================================

/// MS61 T9-a（R14-S28）：四形态计算列计划期点名拒绝且不误标 IDENTITY；
/// IDENTITY 两变体文案不变（Preserve 内联见证）；与 AUTOINCREMENT 声明
/// 共存时计算列拒绝仍命中，AUTOINCREMENT 声明面健康对照保持。
#[test]
fn generated_computed_column_is_named_rejected() {
    // 四形态：GENERATED+STORED、GENERATED+VIRTUAL、裸 GENERATED、AS 简写。
    for (ddl, form) in [
        (
            "CREATE TABLE c (a INT, b INT GENERATED ALWAYS AS (a+1) STORED)",
            "STORED",
        ),
        (
            "CREATE TABLE c (a INT, b INT GENERATED ALWAYS AS (a+1) VIRTUAL)",
            "VIRTUAL",
        ),
        (
            "CREATE TABLE c (a INT, b INT GENERATED ALWAYS AS (a+1))",
            "bare GENERATED",
        ),
        (
            "CREATE TABLE c (a INT, b INT AS (a+1) STORED)",
            "AS shorthand",
        ),
    ] {
        let stmts = parse_sql(ddl).unwrap();
        let mut builder = PlanBuilder::new();
        let result = builder.build_plan(&stmts[0]);

        match result {
            Err(e) => {
                let msg = e.to_string();
                assert!(
                    msg.contains("GENERATED AS (expr) computed column"),
                    "{form} 计算列必须点名拒绝，实际: {msg}"
                );
                assert!(
                    !msg.contains("IDENTITY"),
                    "{form} 计算列不得误标 IDENTITY 文案，实际: {msg}"
                );
            }
            Ok(plan) => {
                panic!("Expected computed column rejection for {form}, got {:?}", plan)
            }
        }
    }

    // Preserve：IDENTITY 两变体文案逐字节不变（判别修正不得波及）。
    for (ddl, capability) in [
        (
            "CREATE TABLE s (id INT GENERATED ALWAYS AS IDENTITY, v TEXT)",
            "GENERATED ALWAYS AS IDENTITY",
        ),
        (
            "CREATE TABLE s (id INT GENERATED BY DEFAULT AS IDENTITY, v TEXT)",
            "GENERATED BY DEFAULT AS IDENTITY",
        ),
    ] {
        let stmts = parse_sql(ddl).unwrap();
        let mut builder = PlanBuilder::new();
        let result = builder.build_plan(&stmts[0]);

        match result {
            Err(e) => assert!(
                e.to_string().contains(capability),
                "{capability} 文案必须保持不变，实际: {e}"
            ),
            Ok(plan) => panic!("Expected IDENTITY rejection for {capability}, got {:?}", plan),
        }
    }

    // 组合回归：AUTOINCREMENT 与计算列同表时计算列拒绝命中（Iteration 001
    // 面共存）。
    let ddl = "CREATE TABLE t (id INTEGER PRIMARY KEY AUTOINCREMENT, \
               b INT GENERATED ALWAYS AS (id+1) STORED)";
    let stmts = parse_sql(ddl).unwrap();
    match PlanBuilder::new().build_plan(&stmts[0]) {
        Err(e) => assert!(
            e.to_string().contains("GENERATED AS (expr) computed column"),
            "AUTOINCREMENT 组合必须报计算列拒绝，实际: {e}"
        ),
        Ok(plan) => {
            panic!("Expected computed column rejection in AUTOINCREMENT table, got {:?}", plan)
        }
    }

    // 健康对照：AUTOINCREMENT 声明面不受本修复波及——建表计划照常携带
    // 标记，插入照常成计划（分配面由 auto_increment_test 端到端批次见证）。
    let stmts = parse_sql("CREATE TABLE t2 (id INTEGER PRIMARY KEY AUTOINCREMENT, b TEXT)")
        .unwrap();
    match PlanBuilder::new().build_plan(&stmts[0]) {
        Ok(PhysicalPlan::CreateTable(node)) => {
            assert_eq!(
                node.auto_increment_column.as_deref(),
                Some("id"),
                "AUTOINCREMENT marker must survive the computed column fix"
            );
        }
        other => panic!("Expected CreateTable with autoincrement marker, got {:?}", other),
    }
    let mut builder = PlanBuilder::new();
    builder.register_table("t2", vec!["id".into(), "b".into()], "id");
    let stmts = parse_sql("INSERT INTO t2 (b) VALUES ('x')").unwrap();
    match builder.build_plan(&stmts[0]) {
        Ok(PhysicalPlan::Insert(_)) => {}
        other => panic!("Expected Insert plan for AUTOINCREMENT table, got {:?}", other),
    }
}
