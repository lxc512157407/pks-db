//! PAX v2→v4 值级对拍（plan37 后续②）：逐块逐列逐值比对，物化路径正确性终局门。
//!
//! 用法：cargo run --release --example pax_v2_v4_diff --features manual-bench -- <a.pax> <b.pax>
//! 口径：两文件同块数同列数；每块 keys/deleted/每列每值（含 null 位图）全等。
//! 注意：值级比较经 ColumnValue（单值契约），等值判定用 values_equal 语义。

use pks_db::storage::columnar_store::ColumnValue;
// v4 读函数未在 utils/mod.rs re-export（仅 v3 有），走模块全路径
use pks_db::storage::pax_backend::utils::pax_io_read::read_pax_block_from_slice;
use pks_db::storage::pax_backend::utils::read_pax_block_v3_from_slice;
use std::fs::File;
use std::io::Read;

fn cv_eq(a: &ColumnValue, b: &ColumnValue) -> bool {
    a == b
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 3 {
        eprintln!("用法: pax_v2_v4_diff <a.pax> <b.pax>");
        std::process::exit(2);
    }
    let pa = std::path::PathBuf::from(&args[1]);
    let pb = std::path::PathBuf::from(&args[2]);

    let mut ra = Vec::new();
    File::open(&pa).unwrap().read_to_end(&mut ra).unwrap();
    let mut rb = Vec::new();
    File::open(&pb).unwrap().read_to_end(&mut rb).unwrap();

    let num_columns_a = u32::from_le_bytes(ra[12..16].try_into().unwrap()) as usize;
    let num_columns_b = u32::from_le_bytes(rb[12..16].try_into().unwrap()) as usize;
    let va = u32::from_le_bytes(ra[4..8].try_into().unwrap());
    let vb = u32::from_le_bytes(rb[4..8].try_into().unwrap());
    assert_eq!(num_columns_a, num_columns_b, "列数不一致");
    println!("A: version={va} {num_columns_a} 列 {:.1}MB", ra.len() as f64 / 1e6);
    println!("B: version={vb} {num_columns_b} 列 {:.1}MB", rb.len() as f64 / 1e6);

    let ia = pks_db::storage::pax_backend::utils::pax_stream::read_pax_idx(
        &pa.with_extension("pax.idx"),
    )
    .expect("读 A idx")
    .expect("A 缺 idx");
    let ib = pks_db::storage::pax_backend::utils::pax_stream::read_pax_idx(
        &pb.with_extension("pax.idx"),
    )
    .expect("读 B idx")
    .expect("B 缺 idx");
    assert_eq!(ia.len(), ib.len(), "块数不一致");
    println!("{} 块，开始逐块逐列逐值对拍…", ia.len());

    let t0 = std::time::Instant::now();
    let is_v3a = va >= 3;
    let is_v3b = vb >= 3;
    for i in 0..ia.len() {
        let (sa, ea) = (
            ia[i].0 as usize,
            ia.get(i + 1).map(|e| e.0 as usize).unwrap_or(ra.len()),
        );
        let (sb, eb) = (
            ib[i].0 as usize,
            ib.get(i + 1).map(|e| e.0 as usize).unwrap_or(rb.len()),
        );
        let (ba, _) = if is_v3a {
            read_pax_block_v3_from_slice(&ra[sa..ea], num_columns_a, None).unwrap()
        } else {
            read_pax_block_from_slice(&ra[sa..ea], num_columns_a, None).unwrap()
        };
        let (bb, _) = if is_v3b {
            read_pax_block_v3_from_slice(&rb[sb..eb], num_columns_b, None).unwrap()
        } else {
            read_pax_block_from_slice(&rb[sb..eb], num_columns_b, None).unwrap()
        };
        assert_eq!(ba.row_count, bb.row_count, "块 {i} 行数不一致");
        assert_eq!(ba.keys, bb.keys, "块 {i} keys 不一致");
        assert_eq!(ba.deleted, bb.deleted, "块 {i} deleted 不一致");
        for c in 0..num_columns_a {
            let ca = &ba.columns[c];
            let cb = &bb.columns[c];
            assert_eq!(ca.row_count, cb.row_count, "块 {i} 列 {c} 行数");
            assert_eq!(ca.null_bitmap, cb.null_bitmap, "块 {i} 列 {c} null 位图");
            for r in 0..ca.row_count {
                let va = ca.get(r);
                let vb = cb.get(r);
                match (&va, &vb) {
                    (None, None) => {}
                    (Some(x), Some(y)) => assert!(
                        cv_eq(x, y),
                        "块 {i} 列 {c} 行 {r} 值不一致: {x:?} vs {y:?}"
                    ),
                    _ => panic!("块 {i} 列 {c} 行 {r} 一侧 null 一侧非 null"),
                }
            }
        }
        if (i + 1) % 5000 == 0 {
            println!("  {}/{} 块", i + 1, ia.len());
        }
    }
    println!(
        "✅ 值级对拍全等：{} 块 × {} 列，耗时 {:.1}s",
        ia.len(),
        num_columns_a,
        t0.elapsed().as_secs_f64()
    );
}
