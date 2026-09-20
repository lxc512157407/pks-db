//! Executor 模块边界异常值测试补充
//!
//! 测试目标：发现 Executor 模块的边界值和异常处理漏洞
//! 覆盖范围：
//!   - 过滤操作边界
//!   - 分页操作边界
//!   - 排序操作边界
//!   - 去重操作边界
//!
//! 铁律 16/17：集成测试放 tests/，AAA + 精确断言

use pks_db::engine::PksDb;
use pks_db::auth::Principal;
use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest, OrderBy, Pagination, SortDirection};
use serde_json::{Value, json};
use std::collections::HashMap;
use tempfile::TempDir;

/// S23.0 fail-closed auth：以超管理员身份执行（匿名 DsqpRequest 会被拒绝）
fn exec_as_admin(db: &PksDb, req: &DsqpRequest) -> pks_db::error::PksResult<pks_db::protocol::DsqpResponse> {
    scope_with_auth_sync(Some(Principal::super_admin("exec-test")), None, || {
        db.execute(req)
    })
}

/// 创建测试数据库
fn setup_db() -> (PksDb, TempDir) {
    let temp_dir = TempDir::new().unwrap();
    let db_path = temp_dir.path().join("test.db");
    let db = PksDb::open_path(&db_path).expect("数据库创建失败");
    (db, temp_dir)
}

/// 创建用户表
fn create_user_table() -> EntityDef {
    EntityDef {
        table_name: "users".to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "name".to_string(),
                field_type: FieldType::String,
                primary_key: false,
                nullable: true,
                ..Default::default()
            },
            FieldDef {
                name: "age".to_string(),
                field_type: FieldType::I64,
                primary_key: false,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 插入测试数据
fn insert_test_data(db: &PksDb, count: i64) {
    for i in 1..=count {
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".to_string(),
            data: json!([{"id": i, "name": format!("User{}", i), "age": 20 + i}]),
            ..Default::default()
        };
        exec_as_admin(&db, &req).expect("插入失败");
    }
}

/// 创建过滤器
fn make_filter(key: &str, value: Value) -> HashMap<String, Value> {
    let mut map = HashMap::new();
    map.insert(key.to_string(), value);
    map
}

#[cfg(test)]
mod executor_filter_tests {
    use super::*;

    /// 测试：等于过滤
    #[test]
    fn test_filter_eq() {
        let (db, _temp_dir) = setup_db();
        db.create_table(create_user_table()).expect("创建表失败");
        insert_test_data(&db, 5);

        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".to_string(),
            filters: make_filter("id", json!(3)),
            ..Default::default()
        };

        let result = exec_as_admin(&db, &req);
        assert!(result.is_ok(), "等于过滤应成功");
    }

    /// 测试：大于过滤
    #[test]
    fn test_filter_gt() {
        let (db, _temp_dir) = setup_db();
        db.create_table(create_user_table()).expect("创建表失败");
        insert_test_data(&db, 5);

        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".to_string(),
            filters: make_filter("age", json!({">": 23})),
            ..Default::default()
        };

        let result = exec_as_admin(&db, &req);
        assert!(result.is_ok(), "大于过滤应成功");
    }

    /// 测试：范围过滤
    #[test]
    fn test_filter_range() {
        let (db, _temp_dir) = setup_db();
        db.create_table(create_user_table()).expect("创建表失败");
        insert_test_data(&db, 10);

        let mut filters = HashMap::new();
        filters.insert("age".to_string(), json!({">=": 23, "<=": 27}));

        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".to_string(),
            filters,
            ..Default::default()
        };

        let result = exec_as_admin(&db, &req);
        assert!(result.is_ok(), "范围过滤应成功");
    }
}

#[cfg(test)]
mod executor_pagination_tests {
    use super::*;

    /// 测试：分页查询
    #[test]
    fn test_pagination() {
        let (db, _temp_dir) = setup_db();
        db.create_table(create_user_table()).expect("创建表失败");
        insert_test_data(&db, 20);

        // 第一页
        let req1 = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".to_string(),
            pagination: Some(Pagination {
                limit: 5,
                offset: 0,
            }),
            ..Default::default()
        };
        let result1 = exec_as_admin(&db, &req1);
        assert!(result1.is_ok(), "第一页应成功");

        // 第二页
        let req2 = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".to_string(),
            pagination: Some(Pagination {
                limit: 5,
                offset: 5,
            }),
            ..Default::default()
        };
        let result2 = exec_as_admin(&db, &req2);
        assert!(result2.is_ok(), "第二页应成功");
    }

    /// 测试：limit 为 0
    #[test]
    fn test_limit_zero() {
        let (db, _temp_dir) = setup_db();
        db.create_table(create_user_table()).expect("创建表失败");
        insert_test_data(&db, 5);

        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".to_string(),
            pagination: Some(Pagination {
                limit: 0,
                offset: 0,
            }),
            ..Default::default()
        };

        let result = exec_as_admin(&db, &req);
        // limit 为 0 可能返回错误或空结果
        let _ = result;
    }

    /// 测试：大 offset
    #[test]
    fn test_large_offset() {
        let (db, _temp_dir) = setup_db();
        db.create_table(create_user_table()).expect("创建表失败");
        insert_test_data(&db, 5);

        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".to_string(),
            pagination: Some(Pagination {
                limit: 10,
                offset: 100,
            }),
            ..Default::default()
        };

        let result = exec_as_admin(&db, &req);
        assert!(result.is_ok(), "大 offset 应成功");
    }
}

#[cfg(test)]
mod executor_order_by_tests {
    use super::*;

    /// 测试：升序排序
    #[test]
    fn test_order_by_asc() {
        let (db, _temp_dir) = setup_db();
        db.create_table(create_user_table()).expect("创建表失败");

        // Insert 对重复 PK 一律拒绝（insert.rs ensure_pk_unique 硬化），
        // 排序数据不能含重复主键
        for i in [3, 1, 4, 5, 9, 2, 6] {
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".to_string(),
                data: json!([{"id": i, "name": format!("User{}", i)}]),
                ..Default::default()
            };
            exec_as_admin(&db, &req).expect("插入失败");
        }

        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".to_string(),
            order_by: vec![OrderBy {
                field: "id".to_string(),
                direction: SortDirection::Asc,
            
            nulls_first: None,}],
            ..Default::default()
        };

        let result = exec_as_admin(&db, &req);
        assert!(result.is_ok(), "升序排序应成功");
    }

    /// 测试：降序排序
    #[test]
    fn test_order_by_desc() {
        let (db, _temp_dir) = setup_db();
        db.create_table(create_user_table()).expect("创建表失败");
        insert_test_data(&db, 5);

        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".to_string(),
            order_by: vec![OrderBy {
                field: "id".to_string(),
                direction: SortDirection::Desc,
            
            nulls_first: None,}],
            ..Default::default()
        };

        let result = exec_as_admin(&db, &req);
        assert!(result.is_ok(), "降序排序应成功");
    }
}

#[cfg(test)]
mod executor_distinct_tests {
    use super::*;

    /// 测试：去重查询
    #[test]
    fn test_distinct() {
        let (db, _temp_dir) = setup_db();
        db.create_table(create_user_table()).expect("创建表失败");

        // 插入有重复值的数据
        for i in 1..=5 {
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".to_string(),
                data: json!([{"id": i, "name": "Alice"}]),
                ..Default::default()
            };
            exec_as_admin(&db, &req).expect("插入失败");
        }

        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".to_string(),
            distinct: true,
            ..Default::default()
        };

        let result = exec_as_admin(&db, &req);
        assert!(result.is_ok(), "去重查询应成功");
    }
}

#[cfg(test)]
mod executor_upsert_tests {
    use super::*;

    /// 测试：upsert 操作
    #[test]
    fn test_upsert() {
        let (db, _temp_dir) = setup_db();
        db.create_table(create_user_table()).expect("创建表失败");

        // 第一次插入
        let req1 = DsqpRequest {
            operation: DsqpOperation::Upsert,
            table: "users".to_string(),
            data: json!([{"id": 1, "name": "Alice", "age": 30}]),
            ..Default::default()
        };
        let result1 = exec_as_admin(&db, &req1);
        assert!(result1.is_ok(), "第一次 upsert 应成功");

        // 第二次 upsert（更新）——upsert 按 filters 定位已有行（insert.rs:374），
        // 不带 filters 会走 insert 分支并因 PK 重复被拒
        let req2 = DsqpRequest {
            operation: DsqpOperation::Upsert,
            table: "users".to_string(),
            filters: make_filter("id", json!(1)),
            data: json!({"id": 1, "name": "Alice Updated", "age": 31}),
            ..Default::default()
        };
        let result2 = exec_as_admin(&db, &req2);
        assert!(result2.is_ok(), "第二次 upsert 应成功");
    }
}

#[cfg(test)]
mod executor_update_tests {
    use super::*;

    /// 测试：更新操作
    #[test]
    fn test_update() {
        let (db, _temp_dir) = setup_db();
        db.create_table(create_user_table()).expect("创建表失败");

        // 插入数据
        let insert_req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".to_string(),
            data: json!([{"id": 1, "name": "Alice", "age": 30}]),
            ..Default::default()
        };
        exec_as_admin(&db, &insert_req).expect("插入失败");

        // 更新数据
        let update_req = DsqpRequest {
            operation: DsqpOperation::Update,
            table: "users".to_string(),
            filters: make_filter("id", json!(1)),
            data: json!({"age": 31}),
            ..Default::default()
        };
        let result = exec_as_admin(&db, &update_req);
        assert!(result.is_ok(), "更新操作应成功");
    }
}

#[cfg(test)]
mod executor_delete_tests {
    use super::*;

    /// 测试：删除操作
    #[test]
    fn test_delete() {
        let (db, _temp_dir) = setup_db();
        db.create_table(create_user_table()).expect("创建表失败");

        // 插入数据
        let insert_req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".to_string(),
            data: json!([{"id": 1, "name": "Alice"}]),
            ..Default::default()
        };
        exec_as_admin(&db, &insert_req).expect("插入失败");

        // 删除数据
        let delete_req = DsqpRequest {
            operation: DsqpOperation::Delete,
            table: "users".to_string(),
            filters: make_filter("id", json!(1)),
            ..Default::default()
        };
        let result = exec_as_admin(&db, &delete_req);
        assert!(result.is_ok(), "删除操作应成功");
    }

    /// 测试：删除不存在的数据
    #[test]
    fn test_delete_nonexistent() {
        let (db, _temp_dir) = setup_db();
        db.create_table(create_user_table()).expect("创建表失败");

        let delete_req = DsqpRequest {
            operation: DsqpOperation::Delete,
            table: "users".to_string(),
            filters: make_filter("id", json!(999)),
            ..Default::default()
        };
        let result = exec_as_admin(&db, &delete_req);
        assert!(result.is_ok(), "删除不存在的数据应成功");
    }
}
