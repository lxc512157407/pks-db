//! 列存模块 - 负责列存表的创建、插入、扫描
//!
//! 职责：
//! 1. 创建列存表（定义 Schema）
//! 2. 插入列存数据
//! 3. 列存扫描（按列查询）
//! 4. 列存聚合与过滤
//!
//! 设计思想：
//! - 列存适合 OLAP 场景（大量数据聚合分析）
//! - PAX 格式：行组内列存储，兼顾 OLTP 和 OLAP

// 铁律 16/17：columnar_join 的集成测试位于 tests/columnar_join_tests.rs，
// 必须以 pub mod 暴露给外部 crate 才能被集成测试访问（函数本身保持 #[allow(dead_code)]）
pub mod columnar_join;
mod columnar_read;
pub mod pax_query;
#[cfg(feature = "payload_formats")]
mod pax_query_arrow;
mod pax_query_tests;
mod columnar_write;

#[cfg(test)]
mod columnar_route_tests {
    use crate::protocol::operation::DsqpOperation;
    use crate::protocol::DsqpRequest;
    use crate::DsqpExecutor;
    use serde_json::json;
    use std::collections::HashMap;
    use std::sync::Arc;

    fn executor() -> DsqpExecutor {
        let storage = Arc::new(
            pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
        );
        DsqpExecutor::new(storage).with_authorizer(Arc::new(
            crate::auth::rbac::RbacAuthorizer::new(Arc::new(
                crate::auth::rbac::RoleRegistry::default(),
            )),
        ))
    }

    fn col_req(op: DsqpOperation, table: &str, data: serde_json::Value) -> DsqpRequest {
        DsqpRequest {
            operation: op,
            table: table.into(),
            via: HashMap::new(),
            data,
            ..Default::default()
        }
    }

    fn as_admin<F, T>(e: &DsqpExecutor, f: F) -> T
    where
        F: FnOnce(&DsqpExecutor) -> T,
    {
        crate::auth::principal_context::scope_with_auth_sync(
            Some(crate::auth::Principal::super_admin("root")),
            None,
            || f(e),
        )
    }

    #[test]
    fn columnar_create_insert_scan_cycle() {
        let e = executor();
        as_admin(&e, |e| {
            // 1. 建列存表：id i64 + name str
            let r = col_req(
                DsqpOperation::ColumnarCreate,
                "col_t",
                json!({"columns": [
                    {"name": "id", "type": "i64"},
                    {"name": "name", "type": "string"}
                ]}),
            );
            let resp = e.execute(&r).expect("create");
            assert!(resp.error.is_none(), "{:?}", resp.error);

            // 2. 插入 3 行
            let r = col_req(
                DsqpOperation::ColumnarInsert,
                "col_t",
                json!({"rows": [
                    {"id": 1, "name": "a"},
                    {"id": 2, "name": "b"},
                    {"id": 3, "name": "c"}
                ]}),
            );
            let resp = e.execute(&r).expect("insert");
            assert!(resp.error.is_none(), "{:?}", resp.error);

            // 3. 扫描 id 列
            let mut r = col_req(DsqpOperation::ColumnarScan, "col_t", json!({}));
            r.column = Some("id".into());
            let resp = e.execute(&r).expect("scan");
            assert!(resp.error.is_none(), "{:?}", resp.error);
            assert_eq!(resp.total, Some(3), "扫回 3 行");
        })
    }

    #[test]
    fn columnar_create_missing_columns_rejected() {
        let e = executor();
        as_admin(&e, |e| {
            let r = col_req(DsqpOperation::ColumnarCreate, "bad", json!({}));
            let err = e.execute(&r).unwrap_err();
            assert!(err.to_string().contains("columns"), "{err}");
        })
    }

    #[test]
    fn columnar_insert_unknown_table_rejected() {
        let e = executor();
        as_admin(&e, |e| {
            let r = col_req(
                DsqpOperation::ColumnarInsert,
                "ghost",
                json!({"rows": [{"id": 1}]}),
            );
            let err = e.execute(&r).unwrap_err();
            assert!(err.to_string().contains("not found"), "{err}");
        })
    }

    #[test]
    fn columnar_scan_missing_column_rejected() {
        let e = executor();
        as_admin(&e, |e| {
            let r = col_req(DsqpOperation::ColumnarScan, "col_t", json!({}));
            let err = e.execute(&r).unwrap_err();
            assert!(err.to_string().contains("column"), "{err}");
        })
    }

    #[test]
    fn columnar_type_mismatch_zero_write() {
        // 🟠-18.9 原子性：类型不匹配行 → 整批 0 行落盘
        let e = executor();
        as_admin(&e, |e| {
            let create = col_req(
                DsqpOperation::ColumnarCreate,
                "typed",
                json!({"columns": [{"name": "v", "type": "i64"}]}),
            );
            assert!(e.execute(&create).is_ok());

            let bad = col_req(
                DsqpOperation::ColumnarInsert,
                "typed",
                json!({"rows": [
                    {"v": 1},
                    {"v": "not-a-number"}
                ]}),
            );
            let resp = e.execute(&bad).expect("校验失败返回响应体");
            assert!(resp.error.is_some() || resp.status == "error",
                "类型不匹配有错误反馈: {resp:?}");

            // 第 1 行也不落盘（原子性）
            let mut scan = col_req(DsqpOperation::ColumnarScan, "typed", json!({}));
            scan.column = Some("v".into());
            let resp = e.execute(&scan).expect("scan");
            assert_eq!(resp.total, Some(0), "整批 0 行落盘");
        })
    }
}
