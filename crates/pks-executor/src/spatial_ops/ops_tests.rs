//! 空间算子测试（自 ops.rs 内联块外置，内容 1:1）。
#[cfg(test)]
mod spatial_ops_tests {
    //! 空间算子闭环（build → search/knn → persist）+ 请求校验错误面
    //! （Plan41 阶段2：ops.rs 此前零测试）。
    use std::collections::HashMap;
    use serde_json::{json, Value};
    use crate::error::{PksError, PksResult};
    use crate::protocol::{DsqpRequest, DsqpResponse};
    use crate::storage::rtree::types::RTreeIndex;
    use crate::storage::columnar_store::ColumnValue;
    use crate::spatial_ops::ops_persist::execute_spatial_persist;
    use crate::spatial_ops::ops::*;

    use crate::executor::DsqpExecutor;
    use crate::storage::columnar_store::{ColumnDef, ColumnType, ColumnarSchema};
    use crate::storage::pks_backend::StorageBackend;
    use std::sync::Arc;

    /// 构造带空间列（3 Point + 1 Rect）的列存表执行器。
    fn executor_with_spatial_table(table: &str) -> DsqpExecutor {
        let storage: Arc<dyn StorageBackend> = Arc::new(
            crate::storage::bitcask_backend::BitcaskBackend::open_memory().expect("open_memory"),
        );
        let exec = DsqpExecutor::new(storage);
        let schema = ColumnarSchema {
            table_name: table.into(),
            columns: vec![
                ColumnDef { name: "id".into(), col_type: ColumnType::I64, nullable: false, dim: None},
                ColumnDef { name: "loc".into(), col_type: ColumnType::Point, nullable: true, dim: None},
            ],
        };
        let mgr = exec.columnar_tables();
        let mut mgr = mgr.write().expect("lock");
        let t = mgr.create_table(schema);
        // 单列单类型契约（from_values 特殊定长互斥：Point+Rect 混列降 Str）——
        // 主 fixture 全 Point；Rect 分支另起 rect_regions 表。
        let rows = vec![
            [
                ("id", ColumnValue::I64(1)),
                ("loc", ColumnValue::Point(116.40, 39.90)),
            ],
            [
                ("id", ColumnValue::I64(2)),
                ("loc", ColumnValue::Point(116.41, 39.91)),
            ],
            [
                ("id", ColumnValue::I64(3)),
                ("loc", ColumnValue::Point(121.47, 31.23)),
            ],
            [
                ("id", ColumnValue::I64(4)),
                ("loc", ColumnValue::Point(116.42, 39.92)),
            ],
        ]
        .into_iter()
        .map(|pairs| pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect::<HashMap<_, _>>())
        .collect();
        t.insert_batch(rows);
        drop(mgr);
        exec
    }

    fn req(table: &str, col: &str, data: Value) -> DsqpRequest {
        DsqpRequest {
            table: table.into(),
            column: Some(col.into()),
            data,
            ..Default::default()
        }
    }

    #[test]
    fn build_index_point_column_success_shape() {
        let exec = executor_with_spatial_table("pois");
        let r = execute_spatial_build_index(&exec, &req("pois", "loc", json!({}))).expect("build ok");
        assert_eq!(r.status, "success");
        assert_eq!(r.total, Some(1));
        let m = &r.data[0];
        assert_eq!(m["index_key"], json!("pois::loc"));
        assert_eq!(m["item_count"], json!(4), "4 Point 全部入树");
    }

    #[test]
    fn build_index_rect_column_branch() {
        let exec = executor_with_spatial_table("pois");
        // Rect-only 列走 build_from_rects 分支
        let schema = ColumnarSchema {
            table_name: "rect_regions".into(),
            columns: vec![ColumnDef { name: "r".into(), col_type: ColumnType::Rect, nullable: true, dim: None}],
        };
        exec.columnar_tables().write().expect("lock")
            .create_table(schema)
            .insert_batch(vec![
                [("r", ColumnValue::Rect(0.0, 0.0, 1.0, 1.0))]
                    .into_iter().map(|(k, v)| (k.to_string(), v)).collect::<HashMap<_, _>>(),
                [("r", ColumnValue::Rect(2.0, 2.0, 3.0, 3.0))]
                    .into_iter().map(|(k, v)| (k.to_string(), v)).collect::<HashMap<_, _>>(),
            ]);
        let r = execute_spatial_build_index(&exec, &req("rect_regions", "r", json!({}))).expect("rect build ok");
        assert_eq!(r.data[0]["item_count"], json!(2), "2 Rect 入树");
    }

    #[test]
    fn build_index_empty_or_non_spatial_column_err() {
        let exec = executor_with_spatial_table("pois");
        // 非空间列（I64）→ ValidationError
        let schema = ColumnarSchema {
            table_name: "pois_num".into(),
            columns: vec![ColumnDef { name: "n".into(), col_type: ColumnType::I64, nullable: false, dim: None}],
        };
        exec.columnar_tables().write().expect("lock")
            .create_table(schema)
            .insert_batch(vec![[("n", ColumnValue::I64(1))].into_iter().map(|(k, v)| (k.to_string(), v)).collect::<HashMap<_, _>>()]);
        let r = execute_spatial_build_index(&exec, &req("pois_num", "n", json!({})));
        assert!(matches!(r, Err(PksError::ValidationError(_))), "非 Point/Rect 列拒绝: {:?}", r);

        // 空列
        exec.columnar_tables().write().expect("lock").create_table(ColumnarSchema {
            table_name: "pois_empty".into(),
            columns: vec![ColumnDef { name: "loc".into(), col_type: ColumnType::Point, nullable: true, dim: None}],
        });
        let r = execute_spatial_build_index(&exec, &req("pois_empty", "loc", json!({})));
        assert!(matches!(r, Err(PksError::ValidationError(_))), "空列拒绝");
    }

    #[test]
    fn search_window_returns_hits_with_row_payloads() {
        let exec = executor_with_spatial_table("pois");
        execute_spatial_build_index(&exec, &req("pois", "loc", json!({}))).expect("build");

        // 北京 bbox 命中 2 个点，排除上海点与 Rect
        let r = execute_spatial_search(
            &exec,
            &req("pois", "loc", json!({"bbox": [116.0, 39.0, 117.0, 40.0]})),
        )
        .expect("search ok");
        assert_eq!(r.total, Some(3), "北京 bbox 命中 3 行（排除上海点）");
        for row in &r.data {
            let rowid = row["_rowid"].as_u64().expect("_rowid 存在");
            assert!(rowid != 2, "上海点（rowid 2）不得命中，实际命中 {}", rowid);
        }
    }

    #[test]
    fn search_without_index_err() {
        let exec = executor_with_spatial_table("pois");
        let r = execute_spatial_search(
            &exec,
            &req("pois", "loc", json!({"bbox": [0.0, 0.0, 1.0, 1.0]})),
        );
        assert!(
            matches!(&r, Err(PksError::ValidationError(m)) if m.contains("not built")),
            "未建索引须 ValidationError 提示先 build: {:?}",
            r
        );
    }

    #[test]
    fn knn_orders_by_distance_and_attaches_distance() {
        let exec = executor_with_spatial_table("pois");
        execute_spatial_build_index(&exec, &req("pois", "loc", json!({}))).expect("build");

        let mut r = req("pois", "loc", json!({"point": [116.40, 39.90]}));
        r.top_k = Some(2);
        let r = execute_spatial_knn(&exec, &r).expect("knn ok");
        assert_eq!(r.data.len(), 2, "top_k=2 截断");
        let d0 = r.data[0]["_distance"].as_f64().expect("第一行带距离");
        let d1 = r.data[1]["_distance"].as_f64().expect("第二行带距离");
        assert!(d0 <= d1, "按距离升序: {} <= {}", d0, d1);
    }

    #[test]
    fn knn_topk_respected() {
        let exec = executor_with_spatial_table("pois");
        execute_spatial_build_index(&exec, &req("pois", "loc", json!({}))).expect("build");
        let mut r = req("pois", "loc", json!({"point": [116.40, 39.90]}));
        r.top_k = Some(1);
        let r = execute_spatial_knn(&exec, &r).expect("knn");
        assert_eq!(r.data.len(), 1, "top_k=1 只返回最近 1 行");
    }

    #[test]
    fn request_validation_errors_matrix() {
        let exec = executor_with_spatial_table("pois");

        // column 缺失
        let mut no_col = req("pois", "loc", json!({}));
        no_col.column = None;
        assert!(matches!(
            execute_spatial_build_index(&exec, &no_col),
            Err(PksError::ValidationError(_))
        ));

        // data 非对象
        assert!(matches!(
            execute_spatial_search(&exec, &req("pois", "loc", json!("not-object"))),
            Err(PksError::ValidationError(_))
        ));

        // bbox 长度错
        assert!(matches!(
            execute_spatial_search(&exec, &req("pois", "loc", json!({"bbox": [1.0, 2.0]}))),
            Err(PksError::ValidationError(_))
        ));

        // bbox 含非数值
        assert!(matches!(
            execute_spatial_search(&exec, &req("pois", "loc", json!({"bbox": [1.0, "x", 3.0, 4.0]}))),
            Err(PksError::ValidationError(_))
        ));

        // point 长度错（KNN 要求 2）
        assert!(matches!(
            execute_spatial_knn(&exec, &req("pois", "loc", json!({"point": [1.0]}))),
            Err(PksError::ValidationError(_))
        ));

        // 表不存在
        assert!(matches!(
            execute_spatial_build_index(&exec, &req("ghost", "loc", json!({}))),
            Err(PksError::ValidationError(_))
        ));
    }

    #[test]
    fn persist_roundtrip_to_pksr_file() {
        let exec = executor_with_spatial_table("pois");
        execute_spatial_build_index(&exec, &req("pois", "loc", json!({}))).expect("build");

        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("idx.pksr");
        let r = execute_spatial_persist(
            &exec,
            &req("pois", "loc", json!({"path": path.to_str().unwrap()})),
        )
        .expect("persist ok");
        assert_eq!(r.status, "success");
        assert!(path.exists(), ".pksr 文件落盘");
        assert_eq!(r.data[0]["item_count"], json!(4), "持久化统计与建索引一致");
    }

    #[test]
    fn persist_errors_no_index_and_bad_path_field() {
        let exec = executor_with_spatial_table("pois");
        // 未建索引
        let r = execute_spatial_persist(
            &exec,
            &req("pois", "loc", json!({"path": "/tmp/never.pksr"})),
        );
        assert!(matches!(&r, Err(PksError::ValidationError(m)) if m.contains("not built")));

        // 缺 path 字段
        execute_spatial_build_index(&exec, &req("pois", "loc", json!({}))).expect("build");
        let r = execute_spatial_persist(&exec, &req("pois", "loc", json!({})));
        assert!(
            matches!(&r, Err(PksError::ValidationError(m)) if m.contains("data.path")),
            "缺 data.path 须显式拒绝: {:?}",
            r
        );
    }
}
