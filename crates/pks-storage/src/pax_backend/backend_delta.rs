use super::*;
use std::io;
use pks_common::column_value::ColumnValue;

// ========================================================================
// 18-🔴-2: 增量检查点回放（自由函数，供 open_path 在基线加载后调用）
// ========================================================================

/// 把 `<pax_path>.pax_delta` 中的脏块覆盖回内存表，重建 key_index / aeris / total_rows。
///
/// 设计要点：
/// - 与 `save_incremental` 的 `write_delta` 回调（`utils::write_pax_block`）对称，
///   这里用 `utils::read_pax_block_from_slice` 反序列化每个脏块，按 `block_idx`
///   覆盖到 `table.blocks[block_idx]`。脏块在写入时总是整块完整序列化，故直接替换。
/// - 回放完成后 `key_index`/`aeris`/`total_rows` 可能与覆盖后的块不一致
///   （基线加载已建过索引，但被覆盖块改了键），故整体重建。
/// - delta 文件缺失或损坏时**静默降级**：保留基线 + 继续走 WAL replay。
///   不把 delta 损坏升级为 open 失败，因为基线 + WAL 已是可恢复的一致状态
///   （delta 只是省 checkpoint 之间全量刷盘的优化）。
/// - 成功回放后删除 `.pax_delta`：避免下次 open 重复回放过期脏块。
pub(crate) fn apply_incremental_delta(
    table: &mut PaxTable,
    incremental: &IncrementalCheckpoint,
    pax_path: &std::path::Path,
    entity: &pks_common::entity::EntityDef,
) {
    let num_columns = entity.fields.len();
    let replay_result = incremental.read_delta(pax_path, |block_idx, payload| {
        // payload 是已 decode 的单块字节流（read_delta_blocks 内部已调 decode_delta_payload）。
        // batch-1：delta 块切 v5 块帧（[crc][block_len][...]），读取走 read_pax_block_v5_from_slice
        //（v1.13 历史注释：🔴 18-🔴-2 曾误用无 CRC 的 read_pax_block_parallel 导致回放全断——
        //  v5 读函数自带 CRC/长度校验，语义覆盖）。
        use crate::pax_incremental::delta::{decode_cell_patch_set, DELTA_KIND_CELL_PATCH};
        let kind = *payload.first().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "empty delta payload")
        })?;
        let body = &payload[1..];
        if kind == DELTA_KIND_CELL_PATCH {
            // 方案 B cell delta（2026-10-07）：把变更 cell 合并进基块，而非整块替换。
            // 基表 .pax / 内存 PaxBlock 布局 / 读路径全部不动——patch 在此处就地合并。
            let set = decode_cell_patch_set(body).map_err(|e| {
                io::Error::new(io::ErrorKind::InvalidData, format!("cell patch decode: {e}"))
            })?;
            if block_idx < table.blocks.len() {
                let block = &mut table.blocks[block_idx];
                for change in &set.changes {
                    let col = change.col as usize;
                    let row = change.row as usize;
                    if col < block.columns.len() && row < block.row_count {
                        // 克隆一次：widen（借用）后 set（move），避免对存储值二次 clone。
                        let cv = change.value.clone();
                        block.columns[col].widen_zone_map(&cv);
                        block.columns[col].set(row, cv.clone());
                        // Str 新值重插 bloom（与 update_row 同款），防扫描层 bloom 假阴性。
                        if let ColumnValue::Str(s) = &cv {
                            if let Some(bloom) = block.bloom.as_mut() {
                                bloom.insert(&entity.fields[col].name, s, block.row_count as u32);
                            }
                        }
                    }
                }
            }
            Ok(payload.len())
        } else {
        match crate::pax_backend::utils::pax_io_v5::read_pax_block_v5_from_slice(body, num_columns, None) {
            Ok((block, consumed)) => {
                if block_idx < table.blocks.len() {
                    table.blocks[block_idx] = block;
                } else if block_idx == table.blocks.len() {
                    // append 场景：增量期间新加了块
                    table.blocks.push(block);
                } else {
                    // block_idx 跳过中间索引 → 稀疏块表，回放无法保证一致性，
                    // 让调用方按 Err 路径降级。
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!(
                            "delta block_idx {block_idx} > blocks.len() {} (sparse delta unsupported)",
                            table.blocks.len()
                        ),
                    ));
                }
                Ok(consumed)
            }
            Err(e) => Err(e),
        }
        }
    });

    match replay_result {
        Ok(dirty_indices) if !dirty_indices.is_empty() => {
            // 脏块已覆盖成功；整体重建索引（被覆盖块可能换了键集）。
            rebuild_table_indices(table);
            // 回放成功后删除 delta 文件，避免下次 open 重复回放。
            let _ = incremental.remove_delta(pax_path);
            tracing::debug!(
                "delta replayed {} dirty blocks for {}",
                dirty_indices.len(),
                pax_path.display()
            );
        }
        Ok(_) => {
            // 空 delta（无脏块）或 delta 文件本就不存在：无需重建。
        }
        Err(e) => {
            // delta 损坏：保留已加载的基线，不升级为 open 失败。
            // WAL replay 会补上 checkpoint 之后的写入，因此一致性不依赖 delta。
            tracing::warn!(
                "delta replay failed for {}, keeping baseline: {}",
                pax_path.display(),
                e
            );
        }
    }
}

/// 整体重建 PaxTable 的 key_index / aeris / total_rows。
///
/// `key_index` 用 `std::mem::take` 清空（ShardedKeyIndex 实现 Default）后重插；
/// `aeris` 直接换新实例（AerisFilter::new）后逐块 add_block；
/// `total_rows` 累加各块 row_count。
pub(crate) fn rebuild_table_indices(table: &mut PaxTable) {
    // key_index：ShardedKeyIndex 的 insert 是 &self（内部分片锁），无 clear()。
    // 用 Default 直接换一个全新空实例，再逐块重插。
    table.key_index = Default::default();
    for (block_idx, block) in table.blocks.iter().enumerate() {
        for (offset, &key) in block.keys.iter().enumerate() {
            table.key_index.insert(key, (block_idx, offset));
        }
    }

    // aeris：换新实例逐块添加区间。
    table.aeris = crate::aeris_filter::AerisFilter::new();
    for block in &table.blocks {
        if let (Some(&min_key), Some(&max_key)) = (block.keys.iter().min(), block.keys.iter().max())
        {
            table.aeris.add_block(min_key, max_key);
        }
    }

    // total_rows：累加各块行数。
    table.total_rows = table.blocks.iter().map(|b| b.row_count).sum();
}

impl Default for PaxBackend {
    fn default() -> Self {
        Self::new()
    }
}

// ========================================================================
// 方案 B cell delta 测试（2026-10-07）：CELL_PATCH 分支的回放等价 + 损坏降级。
// 走完整 backend 生命周期（new_with_wal → insert → save → update →
// save_incremental → open_path），确保 write_delta 的 cell patch 腿与
// apply_incremental_delta 的合并腿端到端闭环。
// ========================================================================
#[cfg(test)]
mod cell_delta_tests {
    use super::*;
    use crate::pax_backend::PaxBackend;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use pks_common::storage_backend::StorageBackend;
    use std::collections::HashMap;

    fn cell_entity() -> EntityDef {
        EntityDef {
            table_name: "users".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "name".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
            relations: HashMap::new(),
            mode: Default::default(),
            cluster_by: None,
            ..Default::default()
        }
    }

    fn row(name: &str) -> HashMap<String, serde_json::Value> {
        let mut m = HashMap::new();
        m.insert("name".into(), serde_json::json!(name));
        m
    }

    /// CELL_PATCH 回放等价：update 只改少量 cell（走 cell_overlay），增量保存后
    /// 重开，被改 cell 应等于新值、其余 cell 保持基线——证明 cell patch 合并
    /// 与整块帧回放在值语义上等价，且 IO 更小。
    #[test]
    fn save_incremental_cell_patch_replays() {
        let dir = tempfile::tempdir().unwrap();
        let dir_path = dir.path().to_path_buf();
        {
            let b = PaxBackend::new_with_wal(&dir_path).expect("new_with_wal");
            b.create_table(&cell_entity()).unwrap();
            for i in 0..10i64 {
                b.insert("users", i, row(&format!("orig_{i}"))).unwrap();
            }
            // 首次全量落盘（建立基线 .pax + 清空 cell_overlay）。
            b.save(&dir_path).unwrap();
        }

        // 重开 → 改 2 个 cell（key=3、key=7 的 name）→ 增量保存（CELL_PATCH 腿）。
        {
            let b = PaxBackend::open_path(&dir_path).expect("重开");
            b.update("users", 3, row("patched_3")).unwrap();
            b.update("users", 7, row("patched_7")).unwrap();
            b.save_incremental(&dir_path).unwrap();
            assert!(
                dir_path.join("users.pax_delta").exists(),
                "应生成 .pax_delta（update 触发 cell patch 增量）"
            );
        }

        // 二重开 → apply_incremental_delta 合并 cell patch。
        let b2 = PaxBackend::open_path(&dir_path).expect("二重开");
        let get_name = |key: i64| -> String {
            StorageBackend::get(&b2, "users", key)
                .unwrap()
                .expect("存在")
                .get("name")
                .unwrap()
                .as_str()
                .unwrap()
                .to_string()
        };
        assert_eq!(get_name(3), "patched_3", "被改 cell 回放为新值");
        assert_eq!(get_name(7), "patched_7", "被改 cell 回放为新值");
        assert_eq!(get_name(0), "orig_0", "未改 cell 保持基线");
        assert_eq!(get_name(9), "orig_9", "未改 cell 保持基线");
        // 回放成功后 delta 应被删除（防过期脏块重复回放）。
        assert!(
            !dir_path.join("users.pax_delta").exists(),
            "回放成功后 .pax_delta 应删除"
        );
    }

    /// 损坏降级：增量 delta 畸形（声明 payload 远超文件尾）→ read_delta 报
    /// "payload truncated" → apply_incremental_delta 静默保基线，绝不把损坏
    /// delta 当有效数据回放，也绝不 panic。重开后基线值（update 前）保留，
    /// 证明 cell patch 缺失时一致性由基线 + WAL 兜底。
    #[test]
    fn save_incremental_cell_patch_downgrade_keeps_baseline() {
        let dir = tempfile::tempdir().unwrap();
        let dir_path = dir.path().to_path_buf();
        {
            let b = PaxBackend::new_with_wal(&dir_path).expect("new_with_wal");
            b.create_table(&cell_entity()).unwrap();
            for i in 0..10i64 {
                b.insert("users", i, row(&format!("orig_{i}"))).unwrap();
            }
            b.save(&dir_path).unwrap();
        }
        {
            let b = PaxBackend::open_path(&dir_path).expect("重开");
            b.update("users", 3, row("patched_3")).unwrap();
            b.save_incremental(&dir_path).unwrap();
            assert!(dir_path.join("users.pax_delta").exists());
        }

        // 把 delta 改写为「头合法但 payload 截断」的畸形文件：
        // header(28) + DeltaBlockHeader(8, payload_len=9999) → 越过文件尾 → 截断错误。
        let delta_path = dir_path.join("users.pax_delta");
        let mut bad = Vec::new();
        bad.extend_from_slice(b"PDELTA");
        bad.extend_from_slice(&2u32.to_le_bytes()); // version（当前）
        bad.extend_from_slice(&1u32.to_le_bytes()); // num_dirty
        bad.extend_from_slice(&1u32.to_le_bytes()); // total
        bad.extend_from_slice(&[0u8; 10]); // reserved
        bad.extend_from_slice(&0u32.to_le_bytes()); // block_index
        bad.extend_from_slice(&9999u32.to_le_bytes()); // payload_len 远超文件尾
        std::fs::write(&delta_path, &bad).unwrap();

        // 重开不得 panic；降级保基线 → update 不生效，仍是 orig_3。
        let b2 = PaxBackend::open_path(&dir_path).expect("重开（降级不失败）");
        let name3 = StorageBackend::get(&b2, "users", 3)
            .unwrap()
            .expect("存在")
            .get("name")
            .unwrap()
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(name3, "orig_3", "损坏 delta 降级：update 不生效，保基线");
        let name0 = StorageBackend::get(&b2, "users", 0)
            .unwrap()
            .expect("存在")
            .get("name")
            .unwrap()
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(name0, "orig_0", "基线未受影响");
        // 错误路径不删 delta（保留供排查）。
        assert!(
            delta_path.exists(),
            "错误路径保留损坏 delta 供排查"
        );
    }

    /// 密度守卫（write_delta）：稀疏更新 → CELL_PATCH(kind=1)；密集更新 → 退化为
    /// FULL_BLOCK(kind=0)。保证高密度块不会写出比整块帧更大的 .pax_delta。
    /// 判别依据：read_delta 回调拿到的 payload 首字节即 kind 前缀。
    #[test]
    fn write_delta_density_guard_picks_smaller_leg() {
        use crate::pax_incremental::delta::{DELTA_KIND_CELL_PATCH, DELTA_KIND_FULL_BLOCK};
        use crate::pax_incremental::IncrementalCheckpoint;

        /// 更新前 n_updates 行后增量保存，返回 block 0 的 payload kind 字节。
        fn kind_of_block0(dir_path: &std::path::Path, n_updates: usize) -> u8 {
            {
                let b = PaxBackend::open_path(dir_path).expect("重开");
                for i in 0..n_updates as i64 {
                    b.update("users", i, row(&format!("patched_{i}")))
                        .unwrap();
                }
                b.save_incremental(dir_path).unwrap();
            }
            let mut kind = 0xFFu8;
            let cp = IncrementalCheckpoint::new();
            let pax = dir_path.join("users.pax");
            cp.read_delta(&pax, |block_idx, payload| {
                if block_idx == 0 {
                    kind = payload[0];
                }
                Ok(payload.len())
            })
            .expect("read_delta 应成功");
            kind
        }

        let dir = tempfile::tempdir().unwrap();
        let dir_path = dir.path().to_path_buf();
        {
            let b = PaxBackend::new_with_wal(&dir_path).expect("new_with_wal");
            b.create_table(&cell_entity()).unwrap();
            for i in 0..600i64 {
                b.insert("users", i, row(&format!("orig_{i}"))).unwrap();
            }
            b.save(&dir_path).unwrap();
        }

        // 稀疏（1 行）：远低于 20% 密度守卫阈值 → 应走 CELL_PATCH。
        let sparse_kind = kind_of_block0(&dir_path, 1);
        assert_eq!(
            sparse_kind, DELTA_KIND_CELL_PATCH,
            "稀疏更新应走 cell patch 腿"
        );

        // 密集（450 行 ≈ 块内 88%）：守卫应退化为整块帧，避免写出更大的 delta。
        let dense_kind = kind_of_block0(&dir_path, 450);
        assert_eq!(
            dense_kind, DELTA_KIND_FULL_BLOCK,
            "密集更新应退化为整块帧腿（cell patch 无列压缩会更大）"
        );
    }
}

// ========================================================================
// 方案 B cell delta — IO 收益 benchmark（2026-10-07）
// ------------------------------------------------------------------------
// 目的：量化「只写变更 cell」相对「整块 v5 帧」在 .pax_delta 盘上字节与
// 序列化耗时上的下降幅度。直接调用 write_delta 同款编码原语，保证与现实
// 写路径一致：
//   - FULL_BLOCK 腿：encode_delta_payload([DELTA_KIND_FULL_BLOCK] + write_pax_block_v5(block))
//   - CELL_PATCH 腿：encode_delta_payload([DELTA_KIND_CELL_PATCH] + encode_cell_patch_set(changes))
// 两者盘上每块 = DeltaBlockHeader(8B) + 上述 enveloped 字节；8B 头两种相同，
// 故对比 enveloped 字节即公平。逐密度扫描，展示「改得越少省得越多、改满
// 则收敛到整块」的 HOT 式性质。
// ========================================================================
#[cfg(test)]
mod cell_patch_io_bench {
    use super::*;
    use crate::pax_backend::PaxBlock;
    use crate::pax_backend::utils::pax_io_v5::write_pax_block_v5;
    use crate::pax_incremental::delta::{
        encode_cell_patch_set, encode_delta_payload, CellChange, CellPatchSet,
        DELTA_KIND_CELL_PATCH, DELTA_KIND_FULL_BLOCK,
    };
    use pks_common::column_value::ColumnValue;
    use serde_json::json;
    use std::collections::HashMap;
    use std::time::Instant;

    const BENCH_ROWS: usize = 512;
    const BENCH_COLS: usize = 8;
    const ITERS: u32 = 300;

    fn bench_field_names() -> Vec<String> {
        (0..BENCH_COLS).map(|i| format!("c{i}")).collect()
    }

    /// 构造真实 PaxBlock：8 列混合类型、512 行、值有规律变化以触发列编码压缩。
    fn build_bench_block() -> PaxBlock {
        let fns = bench_field_names();
        let mut rows: Vec<(i64, HashMap<String, serde_json::Value>)> =
            Vec::with_capacity(BENCH_ROWS);
        for r in 0..BENCH_ROWS {
            let mut m = HashMap::new();
            m.insert("c0".into(), json!(r as i64));
            m.insert("c1".into(), json!((r % 16) as i64)); // 小值域 → bitpack/dict
            m.insert("c5".into(), json!((r % 64) as i64));
            m.insert("c2".into(), json!((r as f64) * 0.5));
            m.insert("c6".into(), json!((r % 100) as f64 / 3.0));
            m.insert("c3".into(), json!(format!("short_{r:06}"))); // ~10B
            m.insert("c4".into(), json!(format!("longer-string-payload-number-{r:07}-padding"))); // ~50B
            m.insert("c7".into(), json!(format!("cat_{}", r % 32))); // 32 类 → dict
            rows.push((r as i64, m));
        }
        PaxBlock::rotate_from_rows(&rows, &fns)
    }

    /// 取前 K 个 (col,row)（行主序）作为变更 cell，值为当前值（size 等价重存）。
    fn pick_changes(block: &PaxBlock, k: usize) -> Vec<CellChange> {
        let mut out = Vec::with_capacity(k);
        let cols = block.columns.len();
        let mut taken = 0;
        'outer: for row in 0..block.row_count {
            for col in 0..cols {
                let v = block.columns[col]
                    .get(row)
                    .unwrap_or(ColumnValue::Null);
                out.push(CellChange {
                    col: col as u32,
                    row: row as u32,
                    value: v,
                });
                taken += 1;
                if taken >= k {
                    break 'outer;
                }
            }
        }
        out
    }

    #[test]
    fn cell_patch_io_savings_sweep() {
        let block = build_bench_block();
        let total_cells = block.row_count * block.columns.len();

        // FULL_BLOCK 腿：整块 v5 帧经 RLE 信封。
        let full_raw = {
            let mut raw = Vec::new();
            raw.push(DELTA_KIND_FULL_BLOCK);
            write_pax_block_v5(&mut raw, &block).unwrap();
            raw
        };
        let full_env = encode_delta_payload(&full_raw);
        let full_bytes = full_env.len() + 8; // + DeltaBlockHeader

        // FULL_BLOCK 序列化耗时（v5 编码 + 信封）。
        let t_full = {
            let start = Instant::now();
            for _ in 0..ITERS {
                let mut raw = Vec::new();
                raw.push(DELTA_KIND_FULL_BLOCK);
                write_pax_block_v5(&mut raw, &block).unwrap();
                let _ = encode_delta_payload(&raw);
            }
            start.elapsed().as_nanos() as f64 / ITERS as f64
        };

        // 扫描密度：1、单行(8)、5%、10%、25%、50%、100%。
        let densities: Vec<usize> = vec![
            1,
            BENCH_COLS, // 单行全列
            total_cells * 5 / 100,
            total_cells * 10 / 100,
            total_cells * 25 / 100,
            total_cells * 50 / 100,
            total_cells, // 全部 cell
        ];

        let mut report = String::new();
        report.push_str(&format!(
            "\n### Cell Patch vs Full Block — .pax_delta 单块 IO 收益（{} 行 × {} 列）\n",
            block.row_count, block.columns.len()
        ));
        report.push_str(
            "| 变更 cell 数 | 占块 cell 比 | FULL_BLOCK 字节 | CELL_PATCH 字节 | 节省 % | FULL 编码 ns | CELL 编码 ns |\n",
        );
        report.push_str("|---|---|---|---|---|---|---|\n");
        let mut low_density_wins = false;
        for &k in &densities {
            let changes = pick_changes(&block, k);
            let patch_inner = encode_cell_patch_set(&CellPatchSet { changes }).unwrap();
            let mut patch_raw = Vec::with_capacity(patch_inner.len() + 1);
            patch_raw.push(DELTA_KIND_CELL_PATCH);
            patch_raw.extend_from_slice(&patch_inner);
            let patch_env = encode_delta_payload(&patch_raw);
            let patch_bytes = patch_env.len() + 8;

            let t_patch = {
                let start = Instant::now();
                for _ in 0..ITERS {
                    let inner = encode_cell_patch_set(&CellPatchSet {
                        changes: pick_changes(&block, k),
                    })
                    .unwrap();
                    let mut raw = Vec::with_capacity(inner.len() + 1);
                    raw.push(DELTA_KIND_CELL_PATCH);
                    raw.extend_from_slice(&inner);
                    let _ = encode_delta_payload(&raw);
                }
                start.elapsed().as_nanos() as f64 / ITERS as f64
            };

            let pct = (k as f64 / total_cells as f64) * 100.0;
            let savings = if patch_bytes <= full_bytes {
                (1.0 - patch_bytes as f64 / full_bytes as f64) * 100.0
            } else {
                -(patch_bytes as f64 / full_bytes as f64 - 1.0) * 100.0
            };
            report.push_str(&format!(
                "| {} | {:.2}% | {} | {} | {:.1}% | {:.0} | {:.0} |\n",
                k, pct, full_bytes, patch_bytes, savings, t_full, t_patch
            ));
            if k <= BENCH_COLS {
                low_density_wins = patch_bytes < full_bytes;
            }
        }
        report.push_str("\n（每块的 DeltaBlockHeader 8B 两种相同，已计入；表级总字节 = 单块 × 脏块数）\n");

        println!("{report}");
        // 报告文件（仅在显式设环境变量时写出，避免污染常规测试运行）。
        if let Ok(path) = std::env::var("PKS_CELL_PATCH_BENCH_REPORT") {
            let _ = std::fs::write(&path, &report);
        }

        // 健全性：极低密度下 cell patch 必须明显小于整块。
        assert!(low_density_wins, "极低密度 cell patch 应小于整块帧");
    }
}
