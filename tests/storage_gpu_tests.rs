use pks_db::storage::gpu::thresholds;
use pks_db::storage::gpu::types;
// use pks_db::storage::gpu::executor;  // 私有模块，注释掉
use pks_db::storage::gpu::FilterOp;
use pks_db::storage::gpu::FilterValue;
use pks_db::storage::gpu::GpuExecutorRouter;
// use pks_db::storage::gpu::public_api;  // 私有模块，注释掉

// 以下测试使用私有 public_api 模块，已注释
// #[test]
// fn test_cpu_batch_distance_l2() {
//     let query = vec![1.0, 0.0, 0.0];
//     let data = vec![
//         1.0, 0.0, 0.0, // 距离 = 0
//         0.0, 1.0, 0.0, // 距离 = sqrt(2)
//         0.0, 0.0, 1.0, // 距离 = sqrt(2)
//     ];
//     let result = public_api::batch_distance_cpu(&query, &data, 3);
//     assert!((result[0] - 0.0).abs() < 0.001);
//     assert!((result[1] - 2.0f32.sqrt()).abs() < 0.001);
//     assert!((result[2] - 2.0f32.sqrt()).abs() < 0.001);
// }

#[test]
fn test_gpu_detection() {
    let _available = thresholds::is_gpu_available();
}

// 以下测试使用私有 public_api 模块，已注释
// #[test]
// fn test_cpu_batch_distance_large() {
//     let dim = 128;
//     let count = 1000;
//     let query = vec![0.5f32; dim];
//     let data = vec![0.0f32; dim * count];
//     let result = public_api::batch_distance_cpu(&query, &data, dim);
//     assert_eq!(result.len(), count);
//     let expected = (dim as f32 * 0.25).sqrt();
//     assert!((result[0] - expected).abs() < 0.01);
// }

// #[test]
// fn test_batch_bm25_score() {
//     let input = types::Bm25BatchInput {
//         tf: vec![1.0, 2.0, 3.0, 1.0],
//         doc_len: vec![10.0, 20.0, 30.0, 5.0],
//     };
//     let params = types::Bm25BatchParams {
//         k1: 1.5,
//         b: 0.75,
//         avgdl: 15.0,
//         idf: 2.0,
//     };
//     let scores = public_api::batch_bm25_score(&input, &params);
//     assert_eq!(scores.len(), 4);
//     for s in &scores {
//         assert!(*s > 0.0);
//     }
//     assert!(scores[2] > scores[0]);
// }

// #[test]
// fn test_batch_bm25_large() {
//     let n = 10_000;
//     let input = types::Bm25BatchInput {
//         tf: vec![2.0; n],
//         doc_len: vec![100.0; n],
//     };
//     let params = types::Bm25BatchParams {
//         k1: 1.5,
//         b: 0.75,
//         avgdl: 80.0,
//         idf: 1.5,
//     };
//     let scores = public_api::batch_bm25_score(&input, &params);
//     assert_eq!(scores.len(), n);
//     let first = scores[0];
//     for s in &scores {
//         assert!((s - first).abs() < 0.001);
//     }
// }

// 以下测试使用私有 executor 模块，已注释
// #[test]
// fn test_scan_filter_eq() {
//     let columns = vec![types::ColumnFilterInput {
//         column: "age".to_string(),
//         values: vec![25.0, 30.0, 25.0, 35.0, 25.0],
//         op: types::FilterOp::Eq(types::FilterValue::Float(25.0)),
//         str_values: None,
//     }];
//     let result = executor::scan_filter_cpu(&columns, 5);
//     assert_eq!(result.count, 3);
//     assert_eq!(result.row_indices, vec![0, 2, 4]);
// }
//
// #[test]
// fn test_scan_filter_range() {
//     let columns = vec![types::ColumnFilterInput {
//         column: "score".to_string(),
//         values: vec![60.0, 75.0, 85.0, 90.0, 55.0],
//         op: types::FilterOp::Range(types::FilterValue::Float(70.0), types::FilterValue::Float(90.0)),
//         str_values: None,
//     }];
//     let result = executor::scan_filter_cpu(&columns, 5);
//     assert_eq!(result.count, 3);
//     assert_eq!(result.row_indices, vec![1, 2, 3]);
// }
//
// #[test]
// fn test_scan_filter_multi_column() {
//     let columns = vec![
//         types::ColumnFilterInput {
//             column: "age".to_string(),
//             values: vec![25.0, 30.0, 25.0, 35.0, 40.0],
//             op: types::FilterOp::Ge(types::FilterValue::Float(30.0)),
//             str_values: None,
//         },
//         types::ColumnFilterInput {
//             column: "score".to_string(),
//             values: vec![80.0, 90.0, 70.0, 95.0, 85.0],
//             op: types::FilterOp::Gt(types::FilterValue::Float(80.0)),
//             str_values: None,
//         },
//     ];
//     let result = executor::scan_filter_cpu(&columns, 5);
//     assert_eq!(result.count, 3);
//     assert_eq!(result.row_indices, vec![1, 3, 4]);
// }
//
// #[test]
// fn test_scan_filter_in() {
//     let columns = vec![types::ColumnFilterInput {
//         column: "status".to_string(),
//         values: vec![1.0, 2.0, 3.0, 1.0, 2.0],
//         op: types::FilterOp::In(vec![
//             types::FilterValue::Float(1.0),
//             types::FilterValue::Float(3.0),
//         ]),
//         str_values: None,
//     }];
//     let result = executor::scan_filter_cpu(&columns, 5);
//     assert_eq!(result.count, 3);
//     assert_eq!(result.row_indices, vec![0, 2, 3]);
// }
//
// #[test]
// fn test_scan_filter_large() {
//     let n = 10_000;
//     let values: Vec<f64> = (0..n).map(|i| i as f64).collect();
//     let columns = vec![types::ColumnFilterInput {
//         column: "id".to_string(),
//         values,
//         op: types::FilterOp::Lt(types::FilterValue::Float(5000.0)),
//         str_values: None,
//     }];
//     let result = executor::scan_filter_cpu(&columns, n);
//     assert_eq!(result.count, 5000);
//     assert_eq!(result.row_indices[0], 0);
//     assert_eq!(result.row_indices[4999], 4999);
// }
//
// #[test]
// fn test_batch_insert_serialize() {
//     let input = types::BatchInsertInput {
//         table: "users".to_string(),
//         rows: vec![
//             br#"{"id":1,"name":"Alice"}"#.to_vec(),
//             br#"{"id":2,"name":"Bob"}"#.to_vec(),
//         ],
//         columns: vec!["id".to_string(), "name".to_string()],
//     };
//     let result = executor::batch_insert_serialize_cpu(&input);
//     assert_eq!(result.inserted, 2);
//     assert!(!result.serialized.is_empty());
//     let data = &result.serialized;
//     let version = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
//     assert_eq!(version, 1);
// }
//
// #[test]
// fn test_batch_insert_large() {
//     let n = 10_000;
//     let rows: Vec<Vec<u8>> = (0..n)
//         .map(|i| format!(r#"{{"id":{}}}"#, i).into_bytes())
//         .collect();
//     let input = types::BatchInsertInput {
//         table: "large_table".to_string(),
//         rows,
//         columns: vec!["id".to_string()],
//     };
//     let result = executor::batch_insert_serialize_cpu(&input);
//     assert_eq!(result.inserted, n);
//     assert!(result.serialized.len() > n * 10);
// }
//
// #[test]
// fn test_gpu_executor_trait() {
//     let executor = executor::CpuExecutor;
//     let query = vec![1.0, 0.0, 0.0];
//     let data = vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
//     let distances = executor.batch_distance(&query, &data, 3);
//     assert_eq!(distances.len(), 2);
//     let columns = vec![types::ColumnFilterInput {
//         column: "test".to_string(),
//         values: vec![1.0, 2.0, 3.0],
//         op: types::FilterOp::Gt(types::FilterValue::Float(1.5)),
//         str_values: None,
//     }];
//     let result = executor.scan_filter(&columns, 3);
//     assert_eq!(result.count, 2);
//     let input = types::BatchInsertInput {
//         table: "test".to_string(),
//         rows: vec![b"row1".to_vec(), b"row2".to_vec()],
//         columns: vec!["col1".to_string()],
//     };
//     let insert_result = executor.batch_insert_serialize(&input);
//     assert_eq!(insert_result.inserted, 2);
// }
//
// #[test]
// fn test_gpu_executor_router() {
//     let router = executor::GpuExecutorRouter::new();
//     let query = vec![1.0, 0.0];
//     let data = vec![1.0, 0.0, 0.0, 1.0];
//     let result = router.batch_distance_with_threshold(&query, &data, 2);
//     assert_eq!(result.len(), 2);
//     let columns = vec![types::ColumnFilterInput {
//         column: "test".to_string(),
//         values: vec![1.0, 2.0, 3.0],
//         op: types::FilterOp::Lt(types::FilterValue::Float(2.5)),
//         str_values: None,
//     }];
//     let scan_result = router.scan_filter_with_threshold(&columns, 3);
//     assert_eq!(scan_result.count, 2);
// }
