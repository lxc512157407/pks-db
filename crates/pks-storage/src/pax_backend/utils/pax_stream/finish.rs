//! finish 与集群缓冲（自 writer.rs 1:1 下沉）：finish 落盘 + cluster_buffer_cap + 排序。

//! PaxStreamTableWriter 流式写（自 pax_stream.rs 1:1 下沉）：create/push_row/write_block/finish。

//! plan36 S1a：.pax 流式物化 writer——一次生成终身复用的落盘侧。
//!
//! 与 `flush_table_to_file_with`（全表驻留后一次性落盘）相对，本模块把
//! "攒块→编码压缩→append 文件→即弃"流水化：内存界 = 单块（BLOCK_SIZE 行），
//! 与表规模无关。TPC-H SF=3 lineitem 1.8 亿行物化期内存 MB 级。
//!
//! 值保真度由结构保证：行值进 `PaxTable.buffer`（与 `insert_row`/DSQP 写入
//! 同一 JSON→列存转换路径 `flush_buffer → build_block_from_values`），块由
//! `write_pax_block_with` 写出（与 `save()` 同一编码+压缩出口）——不手工
//! 复刻任何转换逻辑。chunk 表无 persistence，`maybe_rebalance` 首行即返回，
//! 无 evict 空壳风险。
//!
//! 布局与 flush_table_to_file_with 逐字节对齐（header + 字段名表 + 块序列 +
//! 尾部 0x00），产物可被 `load_table_from_file` / `open_path` 直接读取。
//!
//! 旁车索引 `<table>.pax.idx`：
//! - v1：逐块 `[offset u64][row_count u32][key_min i64][key_max i64]`，28B/块
//! - v2（plan44 W1）：基表（同 v1）+ 尾部追加统计节 `PXS1` magic，每块每列
//!   `[null u64][distinct u64]`——供 LazyPaxSource 免解压聚合 null_count，
//!   规划期消除 Q2/Q19 的 15~25ms 统计税。min/max 按列存储但当前不聚合
//!   （plan43 E2 落地时再用）。大 SF 自动落精简档（仅 null/distinct，
//!   块数超阈值切换）。

use std::fs::File;
use std::io::{self, BufWriter, Seek, Write};
use std::path::Path;

use serde_json::Value;

use crate::columnar_store::BLOCK_SIZE;
use crate::pax_backend::pax_table::PaxTable;
use pks_common::entity::EntityDef;

use super::super::pax_io::{CompressionAlgo, PAX_MAGIC};
use super::PaxStreamTableWriter;

impl PaxStreamTableWriter {
    /// 校验实际块数 == 预计算块数（total_rows 传错 = 数据集损坏，立即暴露）。
    pub fn finish(mut self) -> io::Result<u32> {
        // 二十九期：聚类物化——缓冲行按 cluster_by 排序后灌回 chunk.buffer，
        // 走同一构块函数（排序键取行内该列 JSON 值：Number 按数值、String 按
        // 字典序；写侧排好 → 块级 min/max 收紧 → zone map 日期窗剪枝 8×）。
        if let Some(cb) = self.cluster_by.as_ref() {
            let col_idx = self.entity.fields.iter().position(|f| &f.name == cb);
            let ci = col_idx.ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    pks_common::i18n::msg(
                        "pax_stream: cluster_by column {0} not in entity fields",
                        &[&cb],
                    ),
                )
            })?;
            self.cluster_rows.sort_by(|a, b| {
                let ka = a.1.get(ci).cloned().unwrap_or(Value::Null);
                let kb = b.1.get(ci).cloned().unwrap_or(Value::Null);
                json_num_or_str_cmp(&ka, &kb)
            });
            for (key, vec) in std::mem::take(&mut self.cluster_rows) {
                self.chunk.buffer.push((key, vec));
                if self.chunk.buffer.len() >= BLOCK_SIZE {
                    let block = PaxTable::build_block_from_values(
                        &self.chunk.buffer,
                        &self.chunk.field_names,
                        &self.chunk.field_types,
                    );
                    self.chunk.buffer.clear();
                    self.write_block(block)?;
                }
            }
        }
        // 残余 < BLOCK_SIZE 行：同一构块函数直出（与 push_row 攒满路径同源）
        if !self.chunk.buffer.is_empty() {
            let block = PaxTable::build_block_from_values(
                &self.chunk.buffer,
                &self.chunk.field_names,
                &self.chunk.field_types,
            );
            self.chunk.buffer.clear();
            self.write_block(block)?;
        }
        if self.blocks_written != self.expected_blocks {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                pks_common::i18n::msg(
                    "pax_stream: block count mismatch — expected {0}, wrote {1} (wrong total_rows?)",
                    &[
                        &self.expected_blocks.to_string(),
                        &self.blocks_written.to_string(),
                    ],
                ),
            ));
        }
        // v5 无聚类尾段（v1.13 裁决）——直接收尾数据区
        self.w.flush()?;
        self.w.get_ref().sync_data()?;

        // idx v3：统计节头（基表之后）→ bloom 条目 → 列统计节
        if let Some(mut idx) = self.idx.take() {
            // 统计节头：[num_indexed u32][col_ids u32 × num_indexed]
            // 缺省索引列 = 主键列（spec §4.4 v1.6）；物化路径恒主键第 0 列
            idx.write_all(&1u32.to_le_bytes())?;
            idx.write_all(&0u32.to_le_bytes())?;
            // bloom 条目：num_blocks × num_indexed——索引列（主键）位图实生成
            //（SipHash-1-3 双哈希 KM，10bit/key，附录 D.2 口径）
            if let Some(mut bt) = self.bloom_tmp.take() {
                bt.flush()?;
                bt.get_ref().sync_data()?;
                drop(bt);
                let bloom_bytes = std::fs::read(&self.bloom_tmp_path).unwrap_or_default();
                let mut rp = 0usize; // 顺序读游标（块序）
                for _ in 0..self.blocks_written {
                    if bloom_bytes.len() >= rp + 4 {
                        let blen = u32::from_le_bytes(bloom_bytes[rp..rp + 4].try_into().unwrap())
                            as usize;
                        idx.write_all(&[1u8])?;
                        idx.write_all(&(blen as u32).to_le_bytes())?;
                        idx.write_all(&bloom_bytes[rp + 4..rp + 4 + blen])?;
                        rp += 4 + blen;
                    } else {
                        idx.write_all(&[0u8])?; // 无位图兜底（降级 absent）
                    }
                }
            } else {
                for _ in 0..self.blocks_written {
                    idx.write_all(&[0u8])?;
                }
            }
            // 列统计节：[stat_cols u32][每列 num_blocks × [null u32][distinct u32]]
            idx.write_all(&(self.num_columns as u32).to_le_bytes())?;
            for (ci, mut stats) in self.stats_tmp.drain(..).enumerate() {
                stats.flush()?;
                stats.get_ref().sync_data()?;
                drop(stats);
                let sp = &self.stats_tmp_paths[ci];
                let bytes = std::fs::read(sp)?;
                if bytes.len() != self.blocks_written as usize * 8 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        pks_common::i18n::msg(
                            "idx v3 column {0} stats count mismatch: wrote {1} entries",
                            &[&ci.to_string(), &(bytes.len() / 8).to_string()],
                        ),
                    ));
                }
                idx.write_all(&bytes)?;
                let _ = std::fs::remove_file(sp);
            }
            idx.flush()?;
            idx.get_ref().sync_data()?;
        }

        // 最终目录项钉住（create 时 sync 过，这里覆盖全生命周期写入完成态；
        // Windows 上目录句柄 sync 为 no-op，Linux 上保证写入持久）。
        super::super::pax_io::sync_parent_dir(&self.path);
        Ok(self.blocks_written)
    }

    /// 已写入块数（进度回报用）
    pub fn blocks_written(&self) -> u32 {
        self.blocks_written
    }

    /// 表实体定义（调用方复用 schema）
    pub fn entity(&self) -> &EntityDef {
        &self.entity
    }
}

/// 聚类行缓冲上限（BATCH-49 评审防御）：默认 10_000_000 行，
/// `PKS_CLUSTER_BUFFER_MAX_ROWS` 覆盖。OnceLock 缓存——push_row 是逐行
/// 热路径，env::var 每行一次 syscall 不可接受。
pub(crate) fn cluster_buffer_cap() -> usize {
    static CAP: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *CAP.get_or_init(|| {
        std::env::var("PKS_CLUSTER_BUFFER_MAX_ROWS")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|&n| n > 0)
            .unwrap_or(10_000_000)
    })
}

/// 二十九期：聚类排序键比较（Number 统一 f64 数值序；String 字典序；
/// 跨形态 Null 最小——与 zone map/比较语义一致）。仅物化排序用。
fn json_num_or_str_cmp(a: &Value, b: &Value) -> std::cmp::Ordering {
    use Value::*;
    use std::cmp::Ordering;
    match (a, b) {
        (Null, Null) => Ordering::Equal,
        (Null, _) => Ordering::Less,
        (_, Null) => Ordering::Greater,
        (Number(x), Number(y)) => x
            .as_f64()
            .unwrap_or(f64::NAN)
            .partial_cmp(&y.as_f64().unwrap_or(f64::NAN))
            .unwrap_or(Ordering::Equal),
        (String(x), String(y)) => x.cmp(y),
        (Bool(x), Bool(y)) => x.cmp(y),
        // 跨形态：Number < String < Bool（与 serde_json 序列化稳定序一致，
        // 仅保证排序确定性——聚类语义要求同列同型，混合属脏数据）
        (Number(_), _) => Ordering::Less,
        (_, Number(_)) => Ordering::Greater,
        (String(_), _) => Ordering::Less,
        (_, String(_)) => Ordering::Greater,
        _ => Ordering::Equal,
    }
}
