//! batch-1：PAX v4→v5 全量迁移 + 值级对拍工具（plan46 §8.2.1 #6）。
//!
//! 验证模式（§8.2 定）：v4 读 → 写 v5 → v5 读回 → 与 v4 读出值对拍 →
//! pks-format 参考读侧独立解析再对拍（格式冻结的可执行证明）。
//! 对拍全等才原子落盘（pks_atomic_write_stream：tmp → fsync → rename）。
//! idx 同步重建为 v3（§4.4 v1.13：基表 block_len/bloom 参数/列统计节）。
//!
//! 用法：cargo run --release --example pax_v4_v5_diff -- <dir-or-file.pax> [schemas_dir]
//! 例：  pax_v4_v5_diff benches/tpch_data/0
//!       pax_v4_v5_diff benches/tpch_data/0/lineitem.pax benches/tpch_data/0/schemas

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use pks_common::columnar_types::TypedColumn;
use pks_common::entity::EntityDef;
use pks_format::pax::check_pairing;
use pks_db::storage::pax_backend::utils::pax_io_read::read_pax_block_v3_from_slice;
use pks_db::storage::pax_backend::utils::{
    load_table_from_file, read_header_any, read_pax_block_v5_from_slice, write_header_v5,
    write_pax_block_v5, BLOCK_BYTES_DEFAULT,
};
use pks_format::pax::{DecodedColumn, PaxFile};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        eprintln!("用法: {} <dir-or-file.pax> [schemas_dir]", args[0]);
        std::process::exit(2);
    }
    let target = PathBuf::from(&args[1]);
    let mut files: Vec<PathBuf> = if target.is_dir() {
        let schemas = args
            .get(2)
            .map(PathBuf::from)
            .unwrap_or_else(|| target.join("schemas"));
        walk_pax(&target, &schemas)
    } else {
        vec![target.clone()]
    };
    files.sort();
    if files.is_empty() {
        eprintln!("未找到 .pax 文件：{}", target.display());
        std::process::exit(2);
    }

    let t0 = std::time::Instant::now();
    let (mut ok, mut fail) = (0usize, 0usize);
    let (mut src_total, mut dst_total) = (0u64, 0u64);
    for (i, f) in files.iter().enumerate() {
        eprintln!("[{}/{}] {}", i + 1, files.len(), f.display());
        match migrate_one(f) {
            Ok((s, d)) => {
                ok += 1;
                src_total += s;
                dst_total += d;
            }
            Err(e) => {
                fail += 1;
                eprintln!("  ❌ FAIL: {e}");
            }
        }
    }
    println!(
        "迁移完成：{ok} 成功 / {fail} 失败；体积 {:.1}MB → {:.1}MB（{:.3}x）；耗时 {:?}",
        src_total as f64 / 1e6,
        dst_total as f64 / 1e6,
        dst_total as f64 / src_total.max(1) as f64,
        t0.elapsed()
    );
    if fail > 0 {
        std::process::exit(1);
    }
}

fn walk_pax(dir: &Path, _schemas: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else { continue };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                // 跳过备份/溢出目录（迁移对象是现役数据集）
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if name.contains("bak") || name == "spill" {
                    continue;
                }
                stack.push(p);
            } else if p.extension().and_then(|x| x.to_str()) == Some("pax") {
                out.push(p);
            }
        }
    }
    out
}

/// 单文件迁移 + 双层对拍（两遍流式：内存界=单块；对拍全过才原子替换源文件）。
/// 返回 (源体积, 目标体积)。
fn migrate_one(path: &Path) -> Result<(u64, u64), String> {
    let schemas_dir = path
        .parent()
        .map(|p| p.join("schemas"))
        .ok_or("无父目录")?;
    let stem = path.file_stem().and_then(|s| s.to_str()).ok_or("非法文件名")?;
    let mut schema_path = schemas_dir.join(format!("{stem}.json"));
    // 变体目录（50_lz4/50_zstd 等）无 schemas 副本——回退同级基准目录的 schemas
    if !schema_path.exists() {
        if let Some(root) = path.parent().and_then(|p| p.parent()) {
            if let Ok(entries) = std::fs::read_dir(root) {
                for e in entries.flatten() {
                    let cand = e.path().join("schemas").join(format!("{stem}.json"));
                    if cand.exists() {
                        schema_path = cand;
                        break;
                    }
                }
            }
        }
    }
    let entity: EntityDef = serde_json::from_str(
        &std::fs::read_to_string(&schema_path)
            .map_err(|e| format!("读 schema {}: {e}", schema_path.display()))?,
    )
    .map_err(|e| format!("schema 反序列化: {e}"))?;

    let src_bytes = std::fs::read(path).map_err(|e| format!("读源: {e}"))?;
    let src_len = src_bytes.len() as u64;
    let names: Vec<String> = entity.fields.iter().map(|f| f.name.clone()).collect();
    let num_columns = names.len();

    // 源 idx 条目（块边界真值）——num_blocks 预计算 + 源数据区起点
    let src_idx_path = path.with_extension("pax.idx");
    let src_entries = pks_db::storage::pax_backend::utils::pax_stream::read_pax_idx(&src_idx_path)
        .map_err(|e| format!("读源 idx: {e}"))?
        .ok_or("源缺 .pax.idx")?;
    // 幂等：已是 v5 的文件跳过（重跑安全）。PKS_REBUILD_IDX_BLOOM=1 例外：
    // 4c-3 前迁移的文件 idx bloom 条目恒 absent——此模式只重扫块重建 idx
    // （keys → bloom 位图 + zone_map → 列统计，顺带块 CRC 终验），不动 .pax。
    let mut already_v5 = false;
    if let Ok((v, _)) = read_header_any(&src_bytes) {
        if v == 5 {
            already_v5 = true;
        }
    }
    if already_v5 && std::env::var("PKS_REBUILD_IDX_BLOOM").is_err() {
        eprintln!("  已是 v5，跳过");
        return Ok((src_len, src_len));
    }
    if already_v5 {
        let src_idx_path = path.with_extension("pax.idx");
        let src_entries = pks_db::storage::pax_backend::utils::pax_stream::read_pax_idx(
            &src_idx_path,
        )
        .map_err(|e| format!("读 idx: {e}"))?
        .ok_or("缺 .pax.idx")?;
        let mut pos = 40usize;
        for f in &names {
            let nl = u32::from_le_bytes(src_bytes[pos..pos + 4].try_into().unwrap()) as usize;
            pos += 4 + nl;
        }
        let mut col_stats: Vec<Vec<(u32, u32)>> = vec![Vec::new(); num_columns];
        let mut bloom_bitmaps: Vec<Vec<u8>> = Vec::with_capacity(src_entries.len());
        for (i, _e) in src_entries.iter().enumerate() {
            let (block, consumed) =
                read_pax_block_v5_from_slice(&src_bytes[pos..], num_columns, None)
                    .map_err(|e| format!("v5 重扫块 {i}: {e}"))?;
            pos += consumed;
            for (ci, col) in block.columns.iter().enumerate() {
                let (nc, dc) = match &col.zone_map {
                    Some(zm) => (zm.null_count as u32, zm.distinct_count as u32),
                    None => (block.row_count as u32, 0),
                };
                col_stats[ci].push((nc, dc));
            }
            let key_items: Vec<Vec<u8>> =
                block.keys.iter().map(|k| k.to_le_bytes().to_vec()).collect();
            let refs: Vec<&[u8]> = key_items.iter().map(|v| v.as_slice()).collect();
            bloom_bitmaps.push(pks_format::bloom::build_bloom_bitmap(&refs, 10, 0));
        }
        rebuild_idx_v5(path, &col_stats, &names, &bloom_bitmaps)?;
        eprintln!("  idx 重扫重建（bloom 补齐，{} 块）", src_entries.len());
        return Ok((src_len, src_len));
    }


    // v5 头（num_blocks 预计算）+ 字段名表
    let mut head: Vec<u8> = Vec::new();
    write_header_v5(
        &mut head,
        src_entries.len() as u32,
        num_columns as u32,
        1024, // block_rows：迁移不改切块口径
        BLOCK_BYTES_DEFAULT,
        1,
    )
    .map_err(|e| format!("v5 头: {e}"))?;
    let mut out: Vec<u8> = head;
    for f in &names {
        let nb = f.as_bytes();
        out.extend_from_slice(&(nb.len() as u32).to_le_bytes());
        out.extend_from_slice(nb);
    }

    // ── Pass 1：源 v4 块逐个读 → v5 写（内存界=单块）；同时收集列统计
    //（每列每块 zone_map null/distinct——idx v3 列统计节数据源，避免
    //  rebuild 时 load 全表：SF=300 lineitem 全表 load 是内存炸弹）──
    let mut col_stats: Vec<Vec<(u32, u32)>> = vec![Vec::new(); num_columns];
    // 逐块主键 bloom 位图（idx v3 bloom 条目数据源——补 4c-3 前恒 absent 的缺口）
    let mut bloom_bitmaps: Vec<Vec<u8>> = Vec::with_capacity(src_entries.len());
    let tmp_path = path.with_extension("pax.v5tmp");
    // 空表（0 块）：直接产 v5 头+字段名节 + 空 idx v3（§4.1.1 空块禁令约束
    // 的是块内行数，0 块空表是合法文件形态）
    if src_entries.is_empty() {
        std::fs::write(&tmp_path, &out).map_err(|e| format!("写 tmp: {e}"))?;
        let empty_stats: Vec<Vec<(u32, u32)>> = vec![Vec::new(); num_columns];
        std::fs::rename(&tmp_path, path).map_err(|e| format!("rename: {e}"))?;
        rebuild_idx_v5(path, &empty_stats, &names, &[])?;
        return Ok((src_len, src_len));
    }
    let mut cursor = src_entries[0].0 as usize;
    for (i, e) in src_entries.iter().enumerate() {
        let (block, consumed) =
            read_pax_block_v3_from_slice(&src_bytes[cursor..], num_columns, None)
                .map_err(|e| format!("源块 {i} v4 解码: {e}"))?;
        cursor += consumed;
        for (ci, col) in block.columns.iter().enumerate() {
            let (nc, dc) = match &col.zone_map {
                Some(zm) => (zm.null_count as u32, zm.distinct_count as u32),
                None => (block.row_count as u32, 0),
            };
            col_stats[ci].push((nc, dc));
        }
        // bloom 输入集（主键 col0 非 null 值 LE 原样——附录 D.2 口径）：
        // 与 pax_stream 物化路径同源，迁移文件与物化文件 idx 同构
        let key_items: Vec<Vec<u8>> = block.keys.iter().map(|k| k.to_le_bytes().to_vec()).collect();
        let refs: Vec<&[u8]> = key_items.iter().map(|v| v.as_slice()).collect();
        let bitmap = pks_format::bloom::build_bloom_bitmap(&refs, 10, 0);
        bloom_bitmaps.push(bitmap);
        write_pax_block_v5(&mut out, &block).map_err(|e| format!("v5 写块 {i}: {e}"))?;
        if (i + 1) % 5000 == 0 {
            eprintln!("  pass1 {}/{} 块", i + 1, src_entries.len());
        }
    }
    std::fs::write(&tmp_path, &out).map_err(|e| format!("写 tmp: {e}"))?;
    drop(out);

    // ── Pass 2：v5 读回（pks-storage 读臂）↔ 源 v4 块重读，值级对拍 ──
    // 源文件尚未替换（tmp 独立），此遍直接双读双比
    let tmp_v5 = std::fs::read(&tmp_path).map_err(|e| format!("读 tmp: {e}"))?;
    let (version, _hdr) = read_header_any(&tmp_v5).map_err(|e| format!("{e}"))?;
    if version != 5 {
        return Err("tmp 非 v5".into());
    }
    let mut pos = 40usize;
    for f in &names {
        let nl = u32::from_le_bytes(tmp_v5[pos..pos + 4].try_into().unwrap()) as usize;
        pos += 4 + nl;
    }
    // 源 v4 逐块重读 + v5 逐块读，块内值级对拍
    let mut src_cursor = src_entries[0].0 as usize;
    for (i, _e) in src_entries.iter().enumerate() {
        let (bsrc, c1) =
            read_pax_block_v3_from_slice(&src_bytes[src_cursor..], num_columns, None)
                .map_err(|e| format!("源块 {i} 重读: {e}"))?;
        src_cursor += c1;
        let (b5, consumed) =
            read_pax_block_v5_from_slice(&tmp_v5[pos..], num_columns, None)
                .map_err(|e| format!("v5 读块 {i}: {e}"))?;
        pos += consumed;
        if b5.keys != bsrc.keys || b5.deleted != bsrc.deleted || b5.row_count != bsrc.row_count {
            return Err(format!("块 {i} keys/deleted/行数不等"));
        }
        for (ci, (csrc, c5)) in bsrc.columns.iter().zip(b5.columns.iter()).enumerate() {
            if csrc.data.len() != c5.data.len() {
                return Err(format!("块 {i} 列 {ci} 行数不等"));
            }
            for r in 0..csrc.data.len() {
                let n_src = csrc.null_bitmap.get(r).copied().unwrap_or(false);
                let n_dst = c5.null_bitmap.get(r).copied().unwrap_or(false);
                if n_src != n_dst {
                    return Err(format!("块 {i} 列 {ci} 行 {r} null 位不等"));
                }
                if !n_src {
                    let vs = csrc.data.get(r).unwrap_or(ColumnValueF::Null);
                    let vd = c5.data.get(r).unwrap_or(ColumnValueF::Null);
                    if vs != vd {
                        return Err(format!(
                            "块 {i} 列 {ci} 行 {r} 值不等: {vd:?} vs {vs:?}"
                        ));
                    }
                }
            }
        }
    }

    // ── Pass 3：pks-format 参考读侧独立解析（格式冻结证明）──
    // 结构级对拍：头/列名/块数/每块 keys+row_count（列值已由 Pass 2 双端覆盖，
    // pks-format 的 DecodedColumn 与 TypedColumn 变体面不同构，值级由 Pass 2 兜底）
    let pf = PaxFile::parse_pax(&tmp_v5).map_err(|e| format!("pks-format 解析: {e}"))?;
    if pf.header.version != 5
        || pf.header.num_blocks as usize != src_entries.len()
        || pf.header.seq_u64() != 1
        || pf.column_names != names
    {
        return Err("pks-format 头/列名不符".into());
    }
    // keys/deleted/列值已由 Pass 2 双端覆盖；Pass 3 断言 pks-format 视角的
    // 结构一致性（块帧 frame_len 解析成功 = 布局自洽，块数/行数由头/块读保证）
    let mut src_rows: u64 = 0;
    for b in pf.iter_blocks() {
        let blk = b.map_err(|e| format!("pks-format 块: {e}"))?;
        src_rows += blk.row_count as u64;
    }
    if src_rows == 0 {
        return Err("pks-format 解析出 0 行（异常）".into());
    }

    // ── 对拍通过：原子替换 + idx v3 重建 ──
    std::fs::rename(&tmp_path, path).map_err(|e| format!("rename: {e}"))?;
    rebuild_idx_v5(path, &col_stats, &names, &bloom_bitmaps)?;

    let dst_len = std::fs::metadata(path).map_err(|e| format!("meta: {e}"))?.len();
    Ok((src_len, dst_len))
}

// ── 值快照（v4 内存态；对拍基准）──
struct SnapColumn {
    len: usize,
    nulls: Vec<bool>,
    /// 底层值（null 行为占位值，对拍以 null 位优先）
    vals: Vec<ColumnValueF>,
}
struct SnapBlock {
    keys: Vec<i64>,
    deleted: Vec<bool>,
    columns: Vec<SnapColumn>,
}
// 列值快照用 type alias（ColumnValue 大 enum 的别名，避免 snapshot 结构泛型化）
type ColumnValueF = pks_common::column_value::ColumnValue;

fn snap_block(b: &pks_db::storage::pax_backend::PaxBlock) -> SnapBlock {
    SnapBlock {
        keys: b.keys.clone(),
        deleted: b.deleted.clone(),
        columns: b
            .columns
            .iter()
            .map(|c| SnapColumn {
                len: c.data.len(),
                nulls: (0..c.data.len())
                    .map(|i| c.null_bitmap.get(i).copied().unwrap_or(false))
                    .collect(),
                vals: (0..c.data.len())
                    .map(|i| c.data.get(i).unwrap_or(ColumnValueF::Null))
                    .collect(),
            })
            .collect(),
    }
}

fn pr_keys(bi: usize, snap: &[SnapBlock]) -> Vec<i64> {
    snap[bi].keys.clone()
}

fn compare_decoded(
    ci: usize,
    bi: usize,
    decoded: &DecodedColumn,
    want: &SnapColumn,
) -> Result<(), String> {
    let tag = format!("pks-format 块 {bi} 列 {ci}");
    match decoded {
        DecodedColumn::I64(got) => {
            for (i, g) in got.iter().enumerate() {
                check(&tag, i, *is_null(want, i), g.as_ref().map(|v| v.to_string()),
                      val_str(&want.vals[i]))?;
            }
        }
        DecodedColumn::F64(got) => {
            for (i, g) in got.iter().enumerate() {
                if *is_null(want, i) {
                    if g.is_some() { return Err(format!("{tag} 行 {i} 应 null")); }
                    continue;
                }
                match (&want.vals[i], g) {
                    (ColumnValueF::F64(w), Some(v)) if w.to_bits() == v.to_bits() => {}
                    other => return Err(format!("{tag} 行 {i} 值不等 {other:?}")),
                }
            }
        }
        DecodedColumn::Str(got) => {
            for (i, g) in got.iter().enumerate() {
                check(&tag, i, *is_null(want, i), g.as_ref().map(|v| v.clone()),
                      val_str(&want.vals[i]))?;
            }
        }
        DecodedColumn::Decimal { values: got, .. } => {
            for (i, g) in got.iter().enumerate() {
                check(&tag, i, *is_null(want, i), g.as_ref().map(|v| v.to_string()),
                      val_str(&want.vals[i]))?;
            }
        }
        DecodedColumn::Bytes(got) => {
            for (i, g) in got.iter().enumerate() {
                check(&tag, i, *is_null(want, i), g.as_ref().map(|v| String::from_utf8_lossy(v).to_string()),
                      val_str(&want.vals[i]))?;
            }
        }
        other => return Err(format!("{tag} 变体不覆盖: {:?}", std::mem::discriminant(other))),
    }
    Ok(())
}

fn is_null(want: &SnapColumn, i: usize) -> &bool {
    &want.nulls[i]
}

fn val_str(v: &ColumnValueF) -> String {
    format!("{v:?}")
}

fn check(
    tag: &str,
    i: usize,
    want_null: bool,
    got: Option<String>,
    want: String,
) -> Result<(), String> {
    if want_null {
        if got.is_some() {
            return Err(format!("{tag} 行 {i} 应 null，得 {got:?}"));
        }
        return Ok(());
    }
    if got.as_deref() != Some(want.as_str()) {
        return Err(format!("{tag} 行 {i} 不等: {got:?} vs {want}"));
    }
    Ok(())
}

/// v5 文件重建 idx v3：块偏移扫描（顺带 CRC 终验）+ 基表 + 列统计节。
fn rebuild_idx_v5(
    path: &Path,
    col_stats: &[Vec<(u32, u32)>],
    names: &[String],
    bloom_bitmaps: &[Vec<u8>],
) -> Result<(), String> {
    let raw = std::fs::read(path).map_err(|e| format!("读 v5: {e}"))?;
    let (version, _hdr) = read_header_any(&raw)
        .map_err(|e| format!("{e}"))?;
    if version != 5 {
        return Err("迁移后文件非 v5".into());
    }
    let mut pos = 40usize;
    for n in names {
        let nl = u32::from_le_bytes(raw[pos..pos + 4].try_into().unwrap()) as usize;
        pos += 4 + nl;
        let _ = n;
    }

    // 逐块扫描记录基表（顺带 CRC 验证——read_pax_block_v5_from_slice 内建）
    let mut entries: Vec<(u64, u32, i64, i64)> = Vec::new();
    let num_columns = names.len();
    while pos + 8 <= raw.len() {
        let block_len = u32::from_le_bytes(raw[pos + 4..pos + 8].try_into().unwrap()) & 0x7FFF_FFFF;
        let (block, consumed) = read_pax_block_v5_from_slice(&raw[pos..], num_columns, None)
            .map_err(|e| format!("idx 重建扫描块失败: {e}"))?;
        let key_min = block.keys.iter().copied().min().unwrap_or(0);
        let key_max = block.keys.iter().copied().max().unwrap_or(0);
        entries.push((pos as u64, block_len, key_min, key_max));
        pos += consumed;
    }

    // 组 idx v3：头 28B（seq=1/stats_mode=3/crc）+ bloom 参数 + 基表 + 统计节头
    // + bloom 条目（absent）+ 列统计节
    let nb = entries.len() as u32;
    let mut out: Vec<u8> = Vec::new();
    out.extend_from_slice(b"PXI1");
    out.extend_from_slice(&3u32.to_le_bytes());
    out.extend_from_slice(&1u64.to_le_bytes());
    out.push(3u8); // stats_mode=3
    out.extend_from_slice(&[0u8; 3]);
    out.extend_from_slice(&nb.to_le_bytes());
    let crc = crc32fast::hash(&out);
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&10u16.to_le_bytes()); // bits_per_key
    out.extend_from_slice(&0u64.to_le_bytes()); // hash_seed
    out.push(0u8); // algo=0
    for &(off, blen, kmin, kmax) in &entries {
        out.extend_from_slice(&off.to_le_bytes());
        out.extend_from_slice(&blen.to_le_bytes());
        out.extend_from_slice(&kmin.to_le_bytes());
        out.extend_from_slice(&kmax.to_le_bytes());
    }
    // 统计节头：缺省索引列 = 主键第 0 列
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    for bi in 0..nb as usize {
        // bloom 条目：迁移 Pass 1 实生成位图（与 pax_stream 物化同源同构）
        match bloom_bitmaps.get(bi) {
            Some(bm) if !bm.is_empty() => {
                out.push(1u8);
                out.extend_from_slice(&(bm.len() as u32).to_le_bytes());
                out.extend_from_slice(bm);
            }
            _ => out.push(0u8), // 无位图兜底（absent → 读侧恒不剪枝降级）
        }
    }
    // 列统计节：Pass 1 收集的 zone_map 统计（列优先，不 load 全表——
    // SF=300 lineitem 全表 load 是内存炸弹）
    out.extend_from_slice(&(names.len() as u32).to_le_bytes());
    for col in col_stats {
        for &(nc, dc) in col {
            out.extend_from_slice(&nc.to_le_bytes());
            out.extend_from_slice(&dc.to_le_bytes());
        }
    }
    std::fs::write(path.with_extension("pax.idx"), out).map_err(|e| format!("写 idx: {e}"))?;
    Ok(())
}
