//! pax_lazy_stream.rs（LazyChunkStream 流式迭代器，基线 0%）
//!
//! 写 pax 文件 → LazyPaxSource::open → LazyChunkStream 迭代，
//! 覆盖 delta_free/estimated_rows/partitions/next 消费链。

use crate::columnar_store::types::ColumnValue;
use crate::pax_backend::utils::pax_lazy::LazyPaxSource;
use crate::pax_backend::utils::pax_stream::PaxStreamTableWriter;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::ColumnarChunk;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

fn entity_orders() -> EntityDef {
    EntityDef {
        table_name: "orders".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "qty".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn write_sample(path: &std::path::Path, total: i64) -> u32 {
    let mut writer = PaxStreamTableWriter::create(
        path,
        &entity_orders(),
        total as u64,
        crate::pax_backend::utils::CompressionAlgo::Lz4,
        true,
    )
    .unwrap();
    for i in 0..total {
        let row = serde_json::json!({ "id": i, "qty": (i % 50) + 1 });
        writer.push_row(i, row).unwrap();
    }
    writer.finish().unwrap()
}

mod lazy_stream_tests {
    use super::*;

    /// 全量迭代：chunks 行数合计 = 写入行数；接口（delta_free/estimated_rows/partitions）一致
    #[test]
    fn lazy_stream_consumes_all_rows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ls.pax");
        const TOTAL: i64 = 2100;
        let blocks = write_sample(&path, TOTAL);

        let src = Arc::new(LazyPaxSource::open(&path, &entity_orders()).unwrap());
        assert_eq!(src.num_blocks(), blocks as usize);

        let stream = crate::pax_backend::pax_lazy_stream::LazyChunkStream::new(
            Arc::clone(&src),
            None,
            entity_orders(),
            vec![],         // 全列
            HashSet::new(), // 无 delta key
            vec![],         // 无 tail
            "ls".to_string(),
            false,
            Vec::new(), // BATCH-15 七期：col_hints（本测不涉及）,
            vec![], // C-2：gin_probes（本测不涉及）
        );

        assert_eq!(stream.total_blocks(), blocks as usize);
        assert!(stream.delta_free(), "无 delta key 应为 delta-free");
        assert_eq!(stream.estimated_rows(), TOTAL as u64);
        assert!(stream.partitions() >= blocks as usize);

        let mut consumed = 0usize;
        while let Some(chunk) = stream.next_chunk() {
            let chunk: ColumnarChunk = chunk.expect("chunk 解码失败");
            consumed += chunk.num_rows();
        }
        assert_eq!(consumed as i64, TOTAL, "流式消费行数应等于写入行数");
    }

    /// key_range 是**块级剪枝**：与区间完全不相交的块被跳过（块内行不过滤，
    /// 行级过滤由调用方承担——read_block_projected 注释口径）。
    #[test]
    fn lazy_stream_key_range_prunes_disjoint_blocks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ls_range.pax");
        const TOTAL: i64 = 1500; // 跨 2 块：[0,1023] 与 [1024,1499]
        let _ = write_sample(&path, TOTAL);

        let src = Arc::new(LazyPaxSource::open(&path, &entity_orders()).unwrap());

        // 与所有块区间都不相交的范围 → 全部剪枝 → 0 行
        let stream = crate::pax_backend::pax_lazy_stream::LazyChunkStream::new(
            Arc::clone(&src),
            Some((2000, 3000)),
            entity_orders(),
            vec![],
            HashSet::new(),
            vec![],
            "ls_range".to_string(),
            false,
            Vec::new(), // BATCH-15 七期：col_hints（本测不涉及）,
            vec![], // C-2：gin_probes（本测不涉及）
        );
        let mut keys = Vec::new();
        while let Some(chunk) = stream.next_chunk() {
            let chunk = chunk.expect("chunk 解码失败");
            keys.extend(chunk.keys.iter().copied());
        }
        assert!(
            keys.is_empty(),
            "不相交范围应全剪枝，实际返回 {} 行",
            keys.len()
        );

        // 相交范围：只返回相交块（第一块 [0,1023] 与 [500,∞) 相交，第二块 [1024,1499] 也相交）
        let stream = crate::pax_backend::pax_lazy_stream::LazyChunkStream::new(
            Arc::clone(&src),
            Some((500, i64::MAX)),
            entity_orders(),
            vec![],
            HashSet::new(),
            vec![],
            "ls_range2".to_string(),
            false,
            Vec::new(), // BATCH-15 七期：col_hints（本测不涉及）,
            vec![], // C-2：gin_probes（本测不涉及）
        );
        let mut count = 0usize;
        while let Some(chunk) = stream.next_chunk() {
            count += chunk.expect("chunk 解码失败").num_rows();
        }
        assert!(
            count > 0 && count <= 1500,
            "相交范围应有部分行返回：{}",
            count
        );
    }

    /// keys_only（COUNT 优化语义）：零投影消费不 panic
    #[test]
    fn lazy_stream_keys_only_mode() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ls_keys.pax");
        let _ = write_sample(&path, 800);

        let src = Arc::new(LazyPaxSource::open(&path, &entity_orders()).unwrap());
        let stream = crate::pax_backend::pax_lazy_stream::LazyChunkStream::new(
            Arc::clone(&src),
            None,
            entity_orders(),
            vec![],
            HashSet::new(),
            vec![],
            "ls_keys".to_string(),
            true,       // keys_only,
            Vec::new(), // BATCH-15 七期：col_hints（本测不涉及）,
            vec![], // C-2：gin_probes（本测不涉及）
        );
        let mut rows = 0usize;
        while let Some(chunk) = stream.next_chunk() {
            rows += chunk.expect("keys_only chunk").num_rows();
        }
        assert!(rows > 0);
    }

    /// tail 尾块并入流（模拟开库后 delta 写入）
    #[test]
    fn lazy_stream_includes_tail_chunks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ls_tail.pax");
        let _ = write_sample(&path, 500);

        let src = Arc::new(LazyPaxSource::open(&path, &entity_orders()).unwrap());
        // 构造 1 个 tail chunk（50 行）——from_rows 小数据量路径
        let rows: Vec<pks_common::value::Row> = (0..50)
            .map(|i| pks_common::value::Row {
                key: i,
                field_names: std::sync::Arc::new(vec!["id".to_string(), "qty".to_string()]),
                values: vec![
                    pks_common::value::CompactValue::I64(i),
                    pks_common::value::CompactValue::I64((i % 50) + 1),
                ]
                .into(),
             system_values: std::collections::HashMap::new()})
            .collect();
        let tail = vec![ColumnarChunk::from_rows(
            rows,
            &["id".to_string(), "qty".to_string()],
        )];

        let stream = crate::pax_backend::pax_lazy_stream::LazyChunkStream::new(
            Arc::clone(&src),
            None,
            entity_orders(),
            vec![],
            HashSet::new(),
            tail,
            "ls_tail".to_string(),
            false,
            Vec::new(), // BATCH-15 七期：col_hints（本测不涉及）,
            vec![], // C-2：gin_probes（本测不涉及）
        );
        assert_eq!(stream.partitions(), src.num_blocks() + 1, "分区 = 块 + 尾");
        assert!(
            !stream.delta_free(),
            "有 tail 时按非 delta-free 语义（或有尾块）"
        );
    }
}
