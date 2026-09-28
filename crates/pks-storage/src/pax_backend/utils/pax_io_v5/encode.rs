//! v5 列帧编码组（自 pax_io_v5.rs 1:1 下沉）：build_v5_frame + dict/zonemap/16b 辅助。

//! PAX v5 编解码（plan46 §4.1-4.3 冻结口径，batch-1 写侧）
//!
//! 与 v4 的布局差异（全部 plan46 冻结口径，值流编码层与 v4 同源复用）：
//! - 文件头 40B：`block_rows`/`block_bytes` 双阈值 + `seq` u64 + flags（v4 32B 单阈值无 seq）
//! - 块帧：+`block_len` 自描述跳块（`块尾 = 块首 + 4 + block_len`）；deleted 每行 1B → 位图 ⌈n/8⌉
//! - 列帧：公共头 11B（enc_tag u8 **前置** + flags）→ enc 特有 → validity 裸位图 → 数据裸 → zone_map 41B
//!   （v4：enc_tag u32 居中 + region `[is_comp][raw_len][comp_len][payload]` 封装 + zone_map cv 老格式）
//! - 聚类 TLV 尾段：v5 不写不读（v1.13 裁决——cluster_by 迁 EntityDef，plan46 §8.2.1 #2）
//!
//! 跨实现对拍：写出的 v5 由 crates/pks-format 参考读侧独立解析验证（spec 可执行契约）。

use crate::columnar_store::ColumnBlock;
use crate::pax_backend::pax_blocks::PaxBlock;
use crate::zone_map::ZoneMap;
use pks_common::column_value::ColumnValue;
use pks_common::storage_backend::VarLenBuffer;
use std::io;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use super::super::pax_io::PHYS_STR as PHYS_STR_LOCAL;
use super::super::pax_io::{
    PAX_MAGIC, PHYS_DATE, PHYS_I32, PHYS_I64, PHYS_TIME, PHYS_TIMESTAMP, PHYS_U32, PHYS_U64,
    try_dict_raw, try_forbp_raw, typed_fixed_raw, typed_var_raw,
};
use super::super::pax_io_column::{bitmap_to_nulls, fixed_raw_to_typed};
use super::super::pax_io_read::read_keys_from_slice;
use super::codec::{nested_depth, try_fsst_raw, try_list_raw, try_struct_raw, try_vector_raw};
use super::encode_aux::{rebuild_dict_v5, varint_offsets, write_zone_map_v5};
use super::lanes::{VAR_ZSTD_ENABLED, VAR_ZSTD_LOCK, try_zstd_var, v5_lane_record};
use super::xor::float_bits;
use super::xor::try_float_xor_raw;
use super::{
    ENC_V5_DICT, ENC_V5_FIXED, ENC_V5_FLOAT_XOR, ENC_V5_FORBP, ENC_V5_FSST, ENC_V5_LIST,
    ENC_V5_STRUCT, ENC_V5_VAR, ENC_V5_VECTOR, FLAG_HAS_VALIDITY, FLAG_VAR_ZSTD, NESTED_MAX_DEPTH,
    PHYS_NESTED,
};

// ============================================================================
// 常量（与 pks-format/constants.rs 同值——跨实现对拍由参考读侧保证；
// pks-storage 热路径不引 pks-format 类型，只引数值常量时以静态断言对齐）
// ============================================================================

pub(crate) fn build_v5_frame(col: &ColumnBlock) -> io::Result<Vec<u8>> {
    let n = col.data.len();
    let has_null = (0..n).any(|i| col.null_bitmap.get(i).copied().unwrap_or(false));
    let flags = if has_null { FLAG_HAS_VALIDITY } else { 0 };
    let vlen = if has_null { n.div_ceil(8) } else { 0 };
    // VAR 段压缩标记（车道分支内 OR 进来，组装段并入 flags）
    let mut var_zstd = false;

    // validity 位图（bit=1 null；仅 has_null 时存在）
    let mut bitmap = vec![0u8; vlen];
    if has_null {
        for i in 0..n {
            if col.null_bitmap.get(i).copied().unwrap_or(false) {
                bitmap[i / 8] |= 1 << (i % 8);
            }
        }
    }

    // 车道选择（值流层与 v4 同源）
    let (enc_tag, phys, width, enc_specific, data): (u8, u8, u8, Vec<u8>, Vec<u8>) =
        if let Some((phys, width, base, bit_width, packed)) = try_forbp_raw(&col.data) {
            // forbp enc 特有：[base:width][bit_width u8]；数据：packed 裸。
            // DEC128×forbp（v1.13 放开）：数据区前置 scale u8（与 fixed 同规则）
            let mut spec = Vec::with_capacity(width as usize + 2);
            spec.extend_from_slice(&base.to_le_bytes()[..width as usize]);
            spec.push(bit_width);
            if let crate::columnar_store::types::TypedColumn::Decimal128(_, scale) = &col.data {
                spec.push(*scale);
            }
            (ENC_V5_FORBP, phys, width, spec, packed)
        } else if let Some((bits, phys_f, width_bytes)) = float_bits(&col.data) {
            // FLOAT_XOR 车道（batch-2，§4.3.1）：浮点位模式 XOR 前导零。
            // 无收益/值域外 → None 回落 fixed 裸流
            match try_float_xor_raw(&bits, width_bytes) {
                Some((spec, data)) => (ENC_V5_FLOAT_XOR, phys_f, width_bytes, spec, data),
                None => {
                    let (phys, width, raw) = typed_fixed_raw(&col.data).ok_or_else(|| {
                        io::Error::new(io::ErrorKind::InvalidData, "v5 float fallback failed")
                    })?;
                    (ENC_V5_FIXED, phys, width, vec![width], raw)
                }
            }
        } else if let Some((phys, width, raw)) = typed_fixed_raw(&col.data) {
            // fixed enc 特有：[width u8]；数据：裸 LE 值流。
            // DEC128（附录 C #9）：数据区 = [scale u8][16B 值流]——scale 前置
            // 整个数据区（v1.4 写死），帧自描述不依赖 schema
            if let crate::columnar_store::types::TypedColumn::Decimal128(_, scale) = &col.data {
                let mut spec = vec![width];
                spec.push(*scale);
                (ENC_V5_FIXED, phys, width, spec, raw)
            } else {
                (ENC_V5_FIXED, phys, width, vec![width], raw)
            }
        } else if let Some((codebook, refs)) = try_fsst_raw(&col.data, &col.null_bitmap) {
            // FSST 车道（batch-2，§4.3.2）：短重复串（≤8B）符号表——码本比 dict
            // 天然小 3B（u8 计数 vs u32）+ 引用流同宽，短串场景恒优先 dict
            (ENC_V5_FSST, PHYS_STR_LOCAL, 0, codebook, refs)
        } else if let Some((phys, codebook_v4, codes_v4)) =
            try_dict_raw(&col.data, &col.null_bitmap)
        {
            // v5 dict 重编：码本条目 len 收窄 u32→u8（条目 >255B 时本车道不适用），
            // 码流按 null_bitmap 重编——真实符号 1..=distinct（v4 首现序 0 起 +1），
            // null 行恒 0（v5 的 0 号保留语义；v4 靠 validity 屏蔽撞码不可延续）
            match rebuild_dict_v5(&codebook_v4, &codes_v4, &col.null_bitmap, n) {
                Some((enc_specific, codes_v5)) => (ENC_V5_DICT, phys, 0, enc_specific, codes_v5),
                None => {
                    // 条目超长等不适用 → 回落 var 车道
                    let (phys, offsets_raw, bytes_raw) =
                        typed_var_raw(&col.data).ok_or_else(|| {
                            io::Error::new(io::ErrorKind::InvalidData, "v5 var fallback failed")
                        })?;
                    let offsets = varint_offsets(&offsets_raw, n);
                    let (bytes_c, vz) = try_zstd_var(bytes_raw);
                    var_zstd |= vz;
                    (ENC_V5_VAR, phys, 0, offsets, bytes_c)
                }
            }
        } else if let Some((spec, payload)) = try_vector_raw(&col.data) {
            // VECTOR 车道（batch-3，§4.3.3）：f32 平铺；phys 恒 0（F9 裁决）
            (ENC_V5_VECTOR, 0, 0, spec, payload)
        } else if let Some((off_spec, flat_vals)) = try_list_raw(&col.data, &col.null_bitmap) {
            // LIST 嵌套帧（batch-4，§4.3.4）：offsets=enc 特有；数据载荷=子列帧。
            // 子列帧由拍平值域构造（from_values 探测类型）再递归 build——递归深度
            // 前置检超限拒绝
            if nested_depth(&col.data) > NESTED_MAX_DEPTH {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "v5 nested depth > 32 rejected (plan46 §4.3.4)",
                ));
            }
            let mut child = ColumnBlock::from_values(flat_vals);
            child.finalize();
            child.compute_zone_map();
            let mut child_frame = build_v5_frame(&child)?;
            // LIST 行级 null 恒走 validity（enc 特有已含 offsets）
            (
                ENC_V5_LIST,
                PHYS_NESTED,
                0,
                off_spec,
                std::mem::take(&mut child_frame),
            )
        } else if let Some((field_names, cols)) = try_struct_raw(&col.data, &col.null_bitmap) {
            // STRUCT 嵌套帧（batch-4，§4.3.5）：enc 特有 = field_count+字段名节；
            // 数据载荷 = 各字段子帧串联（每帧 data_count 恒等由构造保证）
            if nested_depth(&col.data) > NESTED_MAX_DEPTH {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "v5 nested depth > 32 rejected (plan46 §4.3.5)",
                ));
            }
            let mut spec = Vec::new();
            spec.extend_from_slice(&(field_names.len() as u16).to_le_bytes());
            for name in &field_names {
                spec.extend_from_slice(&(name.len() as u32).to_le_bytes());
                spec.extend_from_slice(name.as_bytes());
            }
            let mut payload = Vec::new();
            for vals in cols {
                let mut child = ColumnBlock::from_values(vals);
                child.finalize();
                child.compute_zone_map();
                let frame = build_v5_frame(&child)?;
                payload.extend_from_slice(&frame);
            }
            (ENC_V5_STRUCT, PHYS_NESTED, 0, spec, payload)
        } else if let Some((phys, offsets_raw, bytes_raw)) = typed_var_raw(&col.data) {
            // v5 var offsets：base u32 + varint 差分 × n（v4 是 u32 差分 × (n+1) 平铺）
            let offsets = varint_offsets(&offsets_raw, n);
            // VAR 段 zstd 选择性压缩（BATCH-15：flags 0x04，读侧按位解）
            let (bytes_c, vz) = try_zstd_var(bytes_raw);
            var_zstd |= vz;
            (ENC_V5_VAR, phys, 0, offsets, bytes_c)
        } else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "v5 frame coverage gap: TypedColumn variant {:?} not in coverage set",
                    col.data.column_type()
                ),
            ));
        };

    // v5 dict 的 enc 特有 = 码本（codes 是数据载荷）——与 var 的
    // （offsets=enc 特有，bytes=数据）对齐段序总规则：
    // 公共头 → enc 特有 → validity → 数据 → zone_map
    // 车道仪表（BATCH-15 第 0 步）：一处覆盖全部车道（含嵌套递归子帧）
    v5_lane_record(enc_tag, n, enc_specific.len() + data.len(), width);

    let (enc_specific, data) = match enc_tag {
        ENC_V5_DICT => {
            // 码本 = enc 特有；码流 = 数据载荷
            (enc_specific, data)
        }
        _ => (enc_specific, data),
    };

    // FSST 帧强制 flags=0（null 走 0xFF 哨兵，无 validity 位图——§4.3.2）
    let flags = if enc_tag == ENC_V5_FSST {
        0
    } else {
        flags | if var_zstd { FLAG_VAR_ZSTD } else { 0 }
    };
    // 恒 has_stats=0 族（附录 D）：
    // - LIST/STRUCT（§4.3.4/4.3.5——无统计语义）
    // - POINT/RECT（32B 超 zone_map 16B——附录 D 明文）
    // - VECTOR（batch-3 裁决：向量无标量 min/max）
    // 列级 compute_zone_map 的通用产物对这些类型无意义，写侧强制丢弃
    let zm_out: Option<ZoneMap> = match enc_tag {
        ENC_V5_LIST | ENC_V5_STRUCT | ENC_V5_VECTOR => None,
        _ => {
            if phys == 22 || phys == 23 {
                None // POINT/RECT
            } else {
                col.zone_map.clone()
            }
        }
    };

    // body = enc 特有 + validity? + 数据 + zone_map 41B
    let mut body = Vec::with_capacity(enc_specific.len() + vlen + data.len() + 41);
    body.extend_from_slice(&enc_specific);
    // FSST：null 编在引用流（0xFF），恒无 validity 位图
    if has_null && enc_tag != ENC_V5_FSST {
        body.extend_from_slice(&bitmap);
    }
    body.extend_from_slice(&data);
    write_zone_map_v5(&mut body, &zm_out)?;

    // frame_len 含公共头自身 11B（spec：从 enc_tag 起至 zone_map 尾）
    let frame_len = (11 + body.len()) as u32;
    let mut frame = Vec::with_capacity(11 + body.len());
    frame.push(enc_tag);
    frame.extend_from_slice(&(n as u32).to_le_bytes());
    frame.extend_from_slice(&frame_len.to_le_bytes());
    frame.push(phys);
    frame.push(flags);
    frame.extend_from_slice(&body);
    Ok(frame)
}
