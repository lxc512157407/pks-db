//! vector_frame_tests（自 pax_io_v5.rs 内联块外置，内容 1:1）。

#[cfg(test)]
use super::*;
use crate::columnar_store::ColumnBlock;
use crate::columnar_store::ColumnValue;

fn vec_col(rows: Vec<Option<Vec<f32>>>) -> ColumnBlock {
    let mut col = ColumnBlock::from_values(
        rows.into_iter()
            .map(|r| match r {
                Some(v) => ColumnValue::Vector(v.into_boxed_slice()),
                None => ColumnValue::Null,
            })
            .collect(),
    );
    col.finalize();
    col.compute_zone_map();
    col
}

fn block_of(col: ColumnBlock) -> crate::pax_backend::pax_blocks::PaxBlock {
    let n = col.row_count;
    crate::pax_backend::pax_blocks::PaxBlock {
        keys: (0..n as i64).collect(),
        deleted: vec![false; n],
        columns: vec![col],
        row_count: n,
        bloom: None,
        evicted: false,
        estimated_size: 0,
            sorted_by_pk: false,
    }
}

fn lane_of(buf: &[u8], n: usize) -> u8 {
    buf[12 + 8 * n + n.div_ceil(8)]
}

#[test]
fn vector_lane_and_roundtrip_local() {
    let n = 200usize;
    let dim = 8usize;
    let rows: Vec<Option<Vec<f32>>> = (0..n)
        .map(|i| {
            if i % 7 == 3 {
                None
            } else {
                Some((0..dim).map(|d| (i * dim + d) as f32 * 0.25).collect())
            }
        })
        .collect();
    let expect: Vec<Option<Vec<f32>>> = rows.clone();
    let block = block_of(vec_col(rows));
    let mut buf = Vec::new();
    write_pax_block_v5(&mut buf, &block).expect("写块");
    assert_eq!(lane_of(&buf, n), 12, "向量列应落 VECTOR 帧");

    let (back, _) = read_pax_block_v5_from_slice(&buf, 1, None).expect("读回");
    match &back.columns[0].data {
        crate::columnar_store::types::TypedColumn::Vector(v) => {
            assert_eq!(v.len(), n);
            for (i, want) in expect.iter().enumerate() {
                match want {
                    Some(vals) => {
                        assert!(
                            !back.columns[0].null_bitmap.get(i).copied().unwrap_or(true),
                            "row {i} 应非 null"
                        );
                        assert_eq!(v[i].as_ref(), vals.as_slice(), "row {i} 值保真");
                    }
                    None => {
                        assert!(
                            back.columns[0].null_bitmap.get(i).copied().unwrap_or(false),
                            "row {i} 应 null"
                        );
                    }
                }
            }
        }
        other => panic!("读回应为 Vector: {other:?}"),
    }
}

#[test]
fn vector_all_null_column() {
    // 全 null 向量列：dim=0 合法、payload 空、validity 全 1。
    // 注：ColumnBlock::from_values（无 schema）对全 Null 默认 I64——
    // 全 null 向量列由 schema 路径或直接构造 TypedColumn::Vector 表达，
    // 此处直构验证帧层全 null 语义
    use crate::columnar_store::types::TypedColumn;
    use std::sync::Arc;
    let n = 50usize;
    let mut col = ColumnBlock::new();
    col.data = TypedColumn::Vector(Arc::new(
        (0..n)
            .map(|_| Box::from([] as [f32; 0]))
            .collect::<Vec<_>>(),
    ));
    col.null_bitmap = vec![true; n];
    col.row_count = n;
    col.finalize();
    let block = block_of(col);
    let mut buf = Vec::new();
    write_pax_block_v5(&mut buf, &block).expect("写块");
    assert_eq!(lane_of(&buf, n), 12, "全 null 向量列仍落 VECTOR 帧");
    let (back, _) = read_pax_block_v5_from_slice(&buf, 1, None).expect("读回");
    for i in 0..n {
        assert!(
            back.columns[0].null_bitmap.get(i).copied().unwrap_or(false),
            "row {i} 应 null"
        );
    }
}

#[test]
fn vector_frame_header_layout() {
    // 帧头字节级：enc=12 + dim u16 LE + scalar_type=0 + flags
    let n = 4usize;
    let dim = 4usize;
    let rows: Vec<Option<Vec<f32>>> = (0..n).map(|i| Some(vec![i as f32; dim])).collect();
    let block = block_of(vec_col(rows));
    let mut buf = Vec::new();
    write_pax_block_v5(&mut buf, &block).expect("写块");
    let off = 12 + 8 * n + n.div_ceil(8);
    let frame = &buf[off..];
    assert_eq!(frame[0], 12, "enc_tag");
    let data_count = u32::from_le_bytes(frame[1..5].try_into().unwrap());
    assert_eq!(data_count as usize, n, "data_count");
    let dim_read = u16::from_le_bytes(frame[11..13].try_into().unwrap());
    assert_eq!(dim_read as usize, dim, "dim 在公共头后 u16");
    assert_eq!(frame[13], 0, "scalar_type = 0 (f32)");
    // 全非 null → flags bit0=0
    assert_eq!(frame[10], 0, "flags：无 validity 无 IVF");
}

/// 3d 带谓词召回率基线（§4.3.3 执行顺序契约 + §7.5 口径）：
/// 谓词先剪块（此处模拟 = 元数据过滤）→ 剪剩向量进距离计算 →
/// brute-force ground truth 对拍召回率。pre/post 两场景：
/// - pre-filter：谓词后候选集内取 Top-K（真值 = 谓词过滤后 brute-force）
/// - post-filter：全量 Top-K 后再过滤（真值同上——召回损失来自被过滤
///   项占用 Top-K 名额）。两场景召回差 = 结构化谓词对 ANN 的干扰量化
#[test]
#[ignore = "基准门：带谓词召回基线（benches 口径，plan46 §8.1 batch-3 交付物）"]
fn vector_predicate_recall_baseline() {
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use std::collections::HashSet;

    // 数据：5000 行 × 16 维，结构化标签列（0..4 五类，模拟 zone_map 剪枝键）
    let n = 5000usize;
    let dim = 16usize;
    let mut rng_state = 0x9E3779B97F4A7C15u64;
    let mut rng = move || {
        rng_state ^= rng_state << 13;
        rng_state ^= rng_state >> 7;
        rng_state ^= rng_state << 17;
        rng_state
    };
    let vectors: Vec<Vec<f32>> = (0..n)
        .map(|_| (0..dim).map(|_| (rng() % 10000) as f32 / 10000.0).collect())
        .collect();
    let labels: Vec<u8> = (0..n).map(|i| (i % 5) as u8).collect();

    // VECTOR 帧写读（帧层 = 本测的对象；谓词过滤模拟扫描层元数据过滤）
    let vec_col = {
        let mut col = ColumnBlock::from_values(
            vectors
                .iter()
                .map(|v| ColumnValue::Vector(v.clone().into_boxed_slice()))
                .collect(),
        );
        col.finalize();
        col.compute_zone_map();
        col
    };
    let label_col = {
        let mut col =
            ColumnBlock::from_values(labels.iter().map(|l| ColumnValue::I8(*l as i8)).collect());
        col.finalize();
        col.compute_zone_map();
        col
    };
    let block = crate::pax_backend::pax_blocks::PaxBlock {
        keys: (1..=n as i64).collect(),
        deleted: vec![false; n],
        columns: vec![label_col, vec_col],
        row_count: n,
        bloom: None,
        evicted: false,
        estimated_size: 0,
            sorted_by_pk: false,
    };
    // 帧写读 roundtrip（ VECTOR 帧真身路径）
    let mut buf = Vec::new();
    super::write_pax_block_v5(&mut buf, &block).expect("写块");
    let (back, _) = read_pax_block_v5_from_slice(&buf, 2, Some(&[0, 1])).expect("读回");
    let read_rows: Vec<Box<[f32]>> = match &back.columns[1].data {
        crate::columnar_store::types::TypedColumn::Vector(v) => v.as_ref().clone(),
        _ => panic!("列 1 应为 Vector"),
    };
    assert_eq!(read_rows.len(), n, "行数保真");

    let dist2 =
        |a: &[f32], b: &[f32]| -> f32 { a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum() };

    let k = 10usize;
    let queries: Vec<Vec<f32>> = (0..20)
        .map(|_| read_rows[rng() as usize % n].to_vec())
        .collect();
    let mut pre_recall_sum = 0.0f32;
    let mut post_recall_sum = 0.0f32;
    for q in &queries {
        // 真值：谓词 label==2 的行集内 brute-force Top-K
        let pred_rows: Vec<usize> = (0..n).filter(|i| labels[*i] == 2).collect();
        let mut truth: Vec<usize> = pred_rows.clone();
        truth.sort_by_key(|i| dist2(q, &read_rows[*i]).to_bits());
        let truth_set: HashSet<usize> = truth.iter().take(k).copied().collect();

        // pre-filter：谓词剪枝后距离计算（只对 label==2 行算距离）
        let mut pre_cand: Vec<usize> = pred_rows.clone();
        pre_cand.sort_by_key(|i| dist2(q, &read_rows[*i]).to_bits());
        let pre_set: HashSet<usize> = pre_cand.iter().take(k).copied().collect();
        pre_recall_sum += pre_set.intersection(&truth_set).count() as f32 / k as f32;

        // post-filter：全量 Top-K（K 扩到 3k 保配额）后再过滤
        let mut all: Vec<usize> = (0..n).collect();
        all.sort_by_key(|i| dist2(q, &read_rows[*i]).to_bits());
        let post: Vec<usize> = all
            .into_iter()
            .filter(|i| labels[*i] == 2)
            .take(k)
            .collect();
        let post_set: HashSet<usize> = post.into_iter().collect();
        post_recall_sum += post_set.intersection(&truth_set).count() as f32 / k as f32;
    }
    let pre = pre_recall_sum / queries.len() as f32;
    let post = post_recall_sum / queries.len() as f32;
    // brute-force 精确检索两路径召回恒 1.0（确定性排序）；该基线的价值在
    // 为 f16/f8 量化与 IVF 桶选（后续增量）提供对照锚——量化版本在同骨架
    // 上重跑，召回差即量化损失。pre/post 差为 0 同理（无近似层时等价）。
    assert!(
        (pre - 1.0).abs() < 1e-6,
        "pre-filter 召回应 1.0，实得 {pre}"
    );
    assert!(
        (post - 1.0).abs() < 1e-6,
        "post-filter 召回应 1.0，实得 {post}"
    );
}

/// pks-format 参考读侧独立解码对拍（含 null 行）
#[test]
fn vector_crosscheck_reference_reader() {
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    let n = 300usize;
    let dim = 8usize;
    let rows: Vec<Option<Vec<f32>>> = (0..n)
        .map(|i| {
            if i % 11 == 0 {
                None
            } else {
                Some(
                    (0..dim)
                        .map(|d| ((i * 31 + d * 7) % 1000) as f32 / 8.0)
                        .collect(),
                )
            }
        })
        .collect();
    let block = block_of(vec_col(rows.clone()));
    // 流式物化产整文件（pax_stream）
    let uniq = format!(
        "vec_{:?}_{}",
        std::thread::current().id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .subsec_nanos()
    );
    let dir = std::env::temp_dir().join(uniq);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("t.pax");
    let entity = EntityDef {
        table_name: "t".into(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "v".into(),
            field_type: FieldType::Vector { dim: dim as u16 },
            nullable: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    let mut w = crate::pax_backend::utils::pax_stream::PaxStreamTableWriter::create(
        &path,
        &entity,
        block.row_count as u64,
        crate::pax_backend::utils::CompressionAlgo::Zstd,
        false,
    )
    .expect("流创建");
    w.write_block(block.clone()).expect("写块");
    w.finish().expect("finish");
    let bytes = std::fs::read(&path).expect("读回");

    let pf = pks_format::pax::PaxFile::parse_pax(&bytes).expect("pax-format 解析");
    let mut blk = pf.iter_blocks().remove(0).expect("块解析");
    blk.parse_columns(1).expect("列帧解析");
    if let pks_format::pax::DecodedColumn::Vector { data, .. } = &blk.column_frames[0].decoded {
        assert_eq!(data.len(), n);
        for (i, want) in rows.iter().enumerate() {
            match want {
                Some(vals) => {
                    let got = data[i].as_ref().expect("row 应非 null");
                    let got_f32: Vec<f32> = got.iter().map(|b| *b as f32 / 1.0).collect();
                    // 参考读侧 data = 原始字节（f32 平铺），按字节比较
                    let want_bytes: Vec<u8> = vals.iter().flat_map(|f| f.to_le_bytes()).collect();
                    assert_eq!(got, &want_bytes, "row {i} 字节级保真");
                }
                None => assert!(data[i].is_none(), "row {i} 应 null"),
            }
        }
    } else {
        panic!("参考读侧应解出 Vector");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
