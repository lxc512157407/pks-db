//! C-2 存储层 JSON 键 GIN 流式剪枝端到端测试。
//!
//! 链路：PaxStreamTableWriter 落盘（.pax + .pax.idx）→ open_path_lazy →
//! `lazy_chunk_stream` 携带 `GinProbe` → stable 块解出后按需建 posting →
//! 候选 PK 集行掩码（`lazy_block_chunk` gin_keep）→ chunk 只含候选行。
//!
//! 剪枝语义 = 必要条件：不在候选集的行对谓词必假（可剪）；在候选集的行
//! 由 FilterExec 兜底终判——本测试同时锚定「剪后行集 = 全量行集与谓词
//! 真值行的交集」（不漏行）与「候选行数 ≤ 全量」（真剪了）。

#[cfg(test)]
use super::PaxBackend;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::{GinProbe, StorageBackend};
use std::collections::HashMap;
use std::sync::Arc;

fn gin_entity() -> EntityDef {
    EntityDef {
        table_name: "gin_t".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "data".into(),
                field_type: FieldType::Json,
                json_gin: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn make_lazy_dir(dir: &std::path::Path, n: i64) {
    {
        let b = PaxBackend::new_with_wal(dir).expect("new_with_wal");
        b.create_table(&gin_entity()).unwrap();
    }
    let mut w = crate::pax_backend::utils::pax_stream::PaxStreamTableWriter::create(
        &dir.join("gin_t.pax"),
        &gin_entity(),
        n as u64,
        crate::pax_backend::utils::CompressionAlgo::Lz4,
        true,
    )
    .expect("stream create");
    for i in 0..n {
        // 偶数行 = {"a": i}，奇数行 = {"b": i}——键空间对半分
        let data = if i % 2 == 0 {
            serde_json::json!({"a": i})
        } else {
            serde_json::json!({"b": i})
        };
        w.push_row(i, serde_json::json!({"id": i, "data": data}))
            .expect("push_row");
    }
    w.finish().expect("finish（.pax + .pax.idx）");
}

fn drain(stream: &Arc<crate::pax_backend::pax_lazy_stream::LazyChunkStream>) -> Vec<i64> {
    let mut keys = Vec::new();
    while let Some(chunk) = stream.next_chunk() {
        let chunk = chunk.expect("chunk 应 Ok");
        keys.extend(chunk.keys.iter().copied());
    }
    keys.sort_unstable();
    keys
}

/// `? 'a'`（键存在）：GinProbe{keys:["a"], all} 剪枝后只剩偶数行。
#[test]
fn gin_probe_prunes_to_key_candidates() {
    let dir = tempfile::tempdir().unwrap();
    make_lazy_dir(dir.path(), 100);
    let b = PaxBackend::open_path_lazy(dir.path()).expect("open_path_lazy");
    assert!(b.has_lazy_scan("gin_t"));

    let fields = vec!["id".to_string(), "data".to_string()];
    let hints: HashMap<String, pks_common::storage_backend::RangeHint> = HashMap::new();

    // 无探测基线：全量 100 行
    let (full, _) = b.lazy_chunk_stream("gin_t", &fields, &hints, &[]).unwrap().unwrap();
    let full_keys = drain(&full);
    assert_eq!(full_keys.len(), 100, "无探测 = 全量");

    // ? 'a'：候选 = 偶数行（探测列在投影内，posting 按需重建）
    let probe_a = GinProbe {
        column: "data".into(),
        keys: vec!["a".into()],
        all: true,
    };
    let (stream, _) = b
        .lazy_chunk_stream("gin_t", &fields, &hints, &[probe_a])
        .unwrap()
        .unwrap();
    let pruned = drain(&stream);
    assert_eq!(
        pruned,
        full_keys.iter().filter(|k| *k % 2 == 0).copied().collect::<Vec<_>>(),
        "剪后行集 = 键 'a' 候选（偶数行），不漏行"
    );
    assert_eq!(pruned.len(), 50, "真剪了（100 → 50）");

    // ?& 'a','b'（交集）：无行同时有两键 → 0 行（整块剪光）
    let probe_all = GinProbe {
        column: "data".into(),
        keys: vec!["a".into(), "b".into()],
        all: true,
    };
    let (stream, _) = b
        .lazy_chunk_stream("gin_t", &fields, &hints, &[probe_all])
        .unwrap()
        .unwrap();
    assert!(drain(&stream).is_empty(), "交集空 = 0 行");

    // ?| 'a','b'（并集）：全量（每行恰有一键）
    let probe_any = GinProbe {
        column: "data".into(),
        keys: vec!["a".into(), "b".into()],
        all: false,
    };
    let (stream, _) = b
        .lazy_chunk_stream("gin_t", &fields, &hints, &[probe_any])
        .unwrap()
        .unwrap();
    assert_eq!(drain(&stream), full_keys, "并集 = 全量放行");
}

/// `@> '{"a":1,"x":9}'` 对象包含：候选 = 含全部 top-level 键的行（偶数行）。
#[test]
fn gin_probe_contains_object_keys() {
    let dir = tempfile::tempdir().unwrap();
    make_lazy_dir(dir.path(), 100);
    let b = PaxBackend::open_path_lazy(dir.path()).expect("open_path_lazy");

    let fields = vec!["id".to_string(), "data".to_string()];
    let hints: HashMap<String, pks_common::storage_backend::RangeHint> = HashMap::new();
    // 探测键含缺席键 'zzz' → 交集空（键级整块剪）
    let probe = GinProbe {
        column: "data".into(),
        keys: vec!["a".into(), "zzz".into()],
        all: true,
    };
    let (stream, _) = b
        .lazy_chunk_stream("gin_t", &fields, &hints, &[probe])
        .unwrap()
        .unwrap();
    assert!(drain(&stream).is_empty(), "缺席键交集空 = 0 行");
}

/// 探测列不在投影集 → 探测被丢弃（保守多扫），行为与无探测一致。
#[test]
fn gin_probe_column_unprojected_falls_back() {
    let dir = tempfile::tempdir().unwrap();
    make_lazy_dir(dir.path(), 100);
    let b = PaxBackend::open_path_lazy(dir.path()).expect("open_path_lazy");

    let fields = vec!["id".to_string()]; // data 列未投影
    let hints: HashMap<String, pks_common::storage_backend::RangeHint> = HashMap::new();
    let probe = GinProbe {
        column: "data".into(),
        keys: vec!["a".into()],
        all: true,
    };
    let (stream, _) = b
        .lazy_chunk_stream("gin_t", &fields, &hints, &[probe])
        .unwrap()
        .unwrap();
    let keys = drain(&stream);
    assert_eq!(keys.len(), 100, "投影外探测弃用 = 全量放行（FilterExec 兜底）");
}

/// C-2（2026-10-21）：eager 路径同款剪枝——`scan_columns_pruned_with_gin`
/// （盘载 load_blocks_v5 已按 json_gin 标记预建 posting，shell 兜底补建）。
#[test]
fn gin_probe_eager_scan_prunes() {
    let dir = tempfile::tempdir().unwrap();
    make_lazy_dir(dir.path(), 100);
    let b = PaxBackend::open_path(dir.path()).expect("open_path eager");

    let fields = vec!["id".to_string(), "data".to_string()];
    let hints: HashMap<String, pks_common::storage_backend::RangeHint> = HashMap::new();

    // 无探测基线：全量 100 行
    let full = b
        .scan_columns_pruned("gin_t", &fields, &hints)
        .expect("scan_columns_pruned");
    let full_keys: Vec<i64> = full.iter().flat_map(|c| c.keys.iter().copied()).collect();
    assert_eq!(full_keys.len(), 100, "无探测 = 全量");

    // ? 'a'：候选 = 偶数行（eager 块循环候选掩码 + 干净块共享禁用回退 gather）
    let probe_a = GinProbe {
        column: "data".into(),
        keys: vec!["a".into()],
        all: true,
    };
    let chunks = b
        .scan_columns_pruned_with_gin("gin_t", &fields, &hints, &[probe_a])
        .expect("scan_columns_pruned_with_gin");
    let mut pruned: Vec<i64> = chunks
        .iter()
        .flat_map(|c| c.keys.iter().copied())
        .collect();
    pruned.sort_unstable();
    assert_eq!(
        pruned,
        full_keys.iter().filter(|k| *k % 2 == 0).copied().collect::<Vec<_>>(),
        "eager 剪后行集 = 键 'a' 候选（偶数行），不漏行"
    );
    assert_eq!(pruned.len(), 50, "真剪了（100 → 50）");

    // 投影列序 = fields 传入序：行键与 data 列值对拍（偶数行 data 含 "a" 键）
    for chunk in &chunks {
        let ci = chunk
            .field_names
            .iter()
            .position(|n| n == "data")
            .expect("投影含 data 列");
        for r in 0..chunk.num_rows() {
            let key = chunk.keys[r];
            assert_eq!(key % 2, 0, "候选行必为偶数键");
            let v = chunk.columns[ci].get_compact(r).to_string();
            assert!(v.contains("\"a\""), "行 {key} data 应含键 a：{v}");
        }
    }
}

/// delta 尾块（开库后写入的 buffer 行）也参与 GIN 行级剪枝。
///
/// 链路：open_path_lazy 后 `insert` 若干新行 → 这些行进 `buffer` →
/// `build_lazy_stream` 物化为 delta 尾块（Compact 逐值载体，无 posting）→
/// `next_tail` 走 `tail_keep_rows` 行级必要条件判定。
///
/// 锚定两向：剪掉的行必假（谓词真值行一个不丢）+ 保留的行不缺（不多留）。
#[test]
fn gin_probe_prunes_delta_tail_rows() {
    let dir = tempfile::tempdir().unwrap();
    make_lazy_dir(dir.path(), 100); // stable：偶数行 {"a":..}、奇数行 {"b":..}
    let mut b = PaxBackend::open_path_lazy(dir.path()).expect("open_path_lazy");

    // delta 尾行：键 200..210，偶数含 "a"、奇数含 "b"（与 stable 同构）
    for i in 200..210i64 {
        let data = if i % 2 == 0 {
            serde_json::json!({"a": i})
        } else {
            serde_json::json!({"b": i})
        };
        let mut row = HashMap::new();
        row.insert("id".to_string(), serde_json::json!(i));
        row.insert("data".to_string(), data);
        b.insert("gin_t", i, row).unwrap();
    }

    let fields = vec!["id".to_string(), "data".to_string()];
    let hints: HashMap<String, pks_common::storage_backend::RangeHint> = HashMap::new();

    // 无探测基线：stable 100 + delta 10 = 110
    let (full, _) = b.lazy_chunk_stream("gin_t", &fields, &hints, &[]).unwrap().unwrap();
    let full_keys = drain(&full);
    assert_eq!(full_keys.len(), 110, "无探测 = stable 100 + delta 10");
    assert!(
        full_keys.iter().any(|k| (200..210).contains(k)),
        "delta 尾行应进入流"
    );

    // ? 'a'（all=true 必要条件）：stable 偶数 50 行 + delta 偶数 5 行
    let probe_a = GinProbe {
        column: "data".into(),
        keys: vec!["a".into()],
        all: true,
    };
    let (stream, _) = b
        .lazy_chunk_stream("gin_t", &fields, &hints, &[probe_a])
        .unwrap()
        .unwrap();
    let pruned = drain(&stream);
    assert_eq!(
        pruned,
        full_keys
            .iter()
            .filter(|k| *k % 2 == 0)
            .copied()
            .collect::<Vec<_>>(),
        "剪后行集 = 键 'a' 候选（stable + delta 偶数行），delta 尾行不漏剪也不误剪"
    );
    assert_eq!(pruned.len(), 55, "真剪了（110 → 55），含 5 个 delta 尾行");

    // ?| 'a','b'（all=false 并集）：键空间对半分 → 两半都留（不多留不少留）
    let probe_any = GinProbe {
        column: "data".into(),
        keys: vec!["a".into(), "b".into()],
        all: false,
    };
    let (stream, _) = b
        .lazy_chunk_stream("gin_t", &fields, &hints, &[probe_any])
        .unwrap()
        .unwrap();
    assert_eq!(
        drain(&stream),
        full_keys,
        "并集覆盖全部键空间 = 全量行（含 delta 尾行）"
    );

    // ?& 'a','b'（all=true 交集）：无行同时有两键 → delta 尾行也须被剪光
    let probe_all = GinProbe {
        column: "data".into(),
        keys: vec!["a".into(), "b".into()],
        all: true,
    };
    let (stream, _) = b
        .lazy_chunk_stream("gin_t", &fields, &hints, &[probe_all])
        .unwrap()
        .unwrap();
    assert!(drain(&stream).is_empty(), "交集空 = 0 行（delta 尾行全剪）");
}
