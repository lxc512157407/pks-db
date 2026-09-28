//! v5 专用 codec（自 pax_io_v5.rs 1:1 下沉）：BitReaderV5 + fsst/vector/list/struct/varint。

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

use super::super::pax_io::{
    PAX_MAGIC, PHYS_DATE, PHYS_I32, PHYS_I64, PHYS_TIME, PHYS_TIMESTAMP, PHYS_U32, PHYS_U64,
    try_dict_raw, try_forbp_raw, typed_fixed_raw, typed_var_raw,
};
use super::super::pax_io_column::{bitmap_to_nulls, fixed_raw_to_typed};
use super::super::pax_io_read::read_keys_from_slice;

// ============================================================================
// 常量（与 pks-format/constants.rs 同值——跨实现对拍由参考读侧保证；
// pks-storage 热路径不引 pks-format 类型，只引数值常量时以静态断言对齐）
// ============================================================================

/// 位读取器（LSB-first，与 BitWriter/validity 位图同口径）
pub(crate) struct BitReaderV5<'a> {
    pub(crate) data: &'a [u8],
    pub(crate) pos: usize, // 位偏移
}

impl<'a> BitReaderV5<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }
    /// 读低 n 位（n ≤ 63；越界 = 帧损坏）
    pub(crate) fn read_bits(&mut self, n: u8) -> io::Result<u64> {
        if n == 0 {
            return Ok(0);
        }
        let n = n as u32;
        let mut v: u64 = 0;
        for i in 0..n {
            let bitpos = self.pos + i as usize;
            let byte = self.data.get(bitpos / 8).copied().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "v5 float_xor bitstream truncated",
                )
            })?;
            let bit = (byte >> (bitpos % 8)) & 1;
            v |= (bit as u64) << i;
        }
        self.pos += n as usize;
        Ok(v)
    }
}

// ============================================================================
// FSST 车道（batch-2，§4.3.2）：段级符号表 + 引用流
//
// plan46 简化语义（与 pks-format 参考读侧 decode_fsst 对齐）：
// - 一 ref = 一行完整值：符号 1..=sym_count（len 1-8B）
// - null 行 = 0xFF 哨兵（不查符号表）；转义 = 0x00 + 原文 1 字节
// - 符号表：[sym_count u8][len u8 + bytes]×sym_count（编号 1 起）
// - flags.bit0 恒 0（null 由 0xFF 承载，无 validity 位图）
//
// 适用：短重复串（分类字段/URL 前缀/枚举）。长串（>8B）无法单符号表示 →
// 车道不适用回落 var/dict。
// ============================================================================

/// FSST 编码：返回 (enc_specific=码本段, data=引用流)。
/// None = 不适用（非 Str / distinct 超 254 / 无收益）。
pub(crate) fn try_fsst_raw(
    t: &crate::columnar_store::types::TypedColumn,
    null_bitmap: &[bool],
) -> Option<(Vec<u8>, Vec<u8>)> {
    use crate::columnar_store::types::TypedColumn;
    let TypedColumn::Str(vlb) = t else {
        return None;
    };
    let n = vlb.len();

    // distinct 值收集（≤8B 才可作符号；>254 超码域）
    let mut symbols: Vec<Vec<u8>> = Vec::new();
    let mut sym_index: std::collections::HashMap<Vec<u8>, u8> = std::collections::HashMap::new();
    let mut refs: Vec<u8> = Vec::with_capacity(n);
    for i in 0..n {
        if null_bitmap.get(i).copied().unwrap_or(false) {
            refs.push(0xFF);
            continue;
        }
        let val: &[u8] = vlb.get(i)?;
        if val.is_empty() || val.len() > 8 {
            return None; // 空串/长串无法单符号表示（空串无字节可表）
        }
        if !sym_index.contains_key(val) {
            if symbols.len() >= 254 {
                return None; // 码域满
            }
            sym_index.insert(val.to_vec(), (symbols.len() + 1) as u8); // 1-indexed
            symbols.push(val.to_vec());
        }
        let idx = sym_index[val];
        // 首字节为 0x00/0xFF 的值与转义/null 哨兵撞码——不能直接引用，
        // 需走转义路径（0x00 + 原文 1B，仅 1B 值可行）
        if val.len() == 1 && (val[0] == 0x00 || val[0] == 0xFF) {
            return None; // 1B 值撞码且转义也撞（0x00 开头）——不适用
        }
        refs.push(idx);
    }
    // 收益判定：码本 + 引用流 vs var 车道粗估（offsets varint ~1-2B/值 + 原文）
    let mut codebook: Vec<u8> = Vec::new();
    codebook.push(symbols.len() as u8);
    for s in &symbols {
        codebook.push(s.len() as u8);
        codebook.extend_from_slice(s);
    }
    let fsst_size = codebook.len() + refs.len();
    let var_est = n.saturating_mul(2)
        + symbols.iter().map(|s| s.len()).sum::<usize>() * (n / symbols.len().max(1));
    if fsst_size >= var_est {
        return None; // 无收益（高 distinct 场景 dict/var 更优）
    }
    Some((codebook, refs))
}

// ============================================================================
// VECTOR 车道（batch-3，§4.3.3）：f32 平铺 + 可选 IVF 旁车
//
// 帧体：[公共头 11B][dim u16][scalar_type u8][validity?][payload][ivf?][zone_map]
// - phys 恒 0（§7.9 F9 裁决——附录 C 无 VECTOR PHYS，占位不校验）
// - scalar_type 首版恒 0（f32）；f16=1/f8=2 的 quant 节后续增量
// - IVF 首版不写（运行时内存索引 + .pksv 旁文件现状延续；flags.bit1=0，
//   帧格式已预留——写侧本函数不产 IVF，读侧遇 bit1=1 的帧支持跳过解析）
// - zone_map 恒 has_stats=0（向量无标量 min/max——附录 D 同 POINT/RECT 裁决）
// ============================================================================

/// VECTOR 编码：返回 (enc_specific, data)。dim 从行数据推断（非空行首行）；
/// 全 null 列 dim=0 合法（payload 空）。None = 非 Vector 列。
pub(crate) fn try_vector_raw(
    t: &crate::columnar_store::types::TypedColumn,
) -> Option<(Vec<u8>, Vec<u8>)> {
    use crate::columnar_store::types::TypedColumn;
    let TypedColumn::Vector(rows) = t else {
        return None;
    };
    let n = rows.len();
    // dim 推断：首个非空行；全空 → 0
    let dim: u16 = rows
        .iter()
        .find(|r| !r.is_empty())
        .map(|r| r.len() as u16)
        .unwrap_or(0);
    // enc 特有 = [dim u16][scalar_type u8]（f32=0）
    let mut spec = Vec::with_capacity(3);
    spec.extend_from_slice(&dim.to_le_bytes());
    spec.push(0u8);
    // payload = 每行定长 dim×4B f32 LE 平铺——null 行也占位（零填充）：
    // 与参考读侧定长切片口径对齐（§7.9 冻结产物：payload_len = count×row_bytes，
    // 行 i 定位 = i*row_bytes，null 语义只由 validity 承载）
    let mut payload = Vec::with_capacity(n * dim as usize * 4);
    for r in rows.iter() {
        for d in 0..dim as usize {
            let f = r.get(d).copied().unwrap_or(0.0);
            payload.extend_from_slice(&f.to_le_bytes());
        }
    }
    Some((spec, payload))
}

// ============================================================================
// LIST/STRUCT 嵌套帧（batch-4，§4.3.4/4.3.5）
//
// LIST：[公共头][list_offsets: base u32+varint 差分×n][validity?][子列帧×1][zone_map 恒 0]
//   子列帧 data_count = offsets[n]（所有行长之和），可递归 enc 6-14
// STRUCT：[公共头][field_count u16][字段名节][validity?][子列帧×field_count][zone_map 恒 0]
//   所有子列帧 data_count 恒等 = 本帧 data_count（读侧校验不等响亮报错）
// 深度：写侧递归计数 >32 拒绝；每个子帧自带 frame_len 可整体跳过
// ============================================================================

/// 递归深度探测（写前置检：超限整体拒绝，不产半截帧）
pub(crate) fn nested_depth(t: &crate::columnar_store::types::TypedColumn) -> u32 {
    use crate::columnar_store::types::TypedColumn;
    match t {
        TypedColumn::List(rows) => {
            1 + rows
                .iter()
                .map(|vals| {
                    // 子值是标量时深度 1；嵌套形态经 ColumnValue::List/Struct 递归
                    vals.iter().map(nested_depth_cv).max().unwrap_or(1)
                })
                .max()
                .unwrap_or(1)
        }
        TypedColumn::Struct(rows) => {
            1 + rows
                .iter()
                .map(|fields| {
                    fields
                        .iter()
                        .map(|(_, v)| nested_depth_cv(v))
                        .max()
                        .unwrap_or(1)
                })
                .max()
                .unwrap_or(1)
        }
        _ => 0,
    }
}

fn nested_depth_cv(v: &ColumnValue) -> u32 {
    match v {
        ColumnValue::List(vals) => 1 + vals.iter().map(nested_depth_cv).max().unwrap_or(0),
        ColumnValue::Struct(fields) => {
            1 + fields
                .iter()
                .map(|(_, v)| nested_depth_cv(v))
                .max()
                .unwrap_or(0)
        }
        _ => 0,
    }
}

/// 子列值域拍平：LIST 的所有行子值串联成 Vec<ColumnValue>（子帧 from_values 输入）
pub(crate) fn try_list_raw(
    t: &crate::columnar_store::types::TypedColumn,
    null_bitmap: &[bool],
) -> Option<(Vec<u8>, Vec<ColumnValue>)> {
    use crate::columnar_store::types::TypedColumn;
    let TypedColumn::List(rows) = t else {
        return None;
    };
    let n = rows.len();
    // offsets（n+1 个）：null 行 offset 对内容未定义（写 0 保持确定性）
    let mut offsets: Vec<u32> = Vec::with_capacity(n + 1);
    offsets.push(0);
    let mut flat: Vec<ColumnValue> = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        let is_null = null_bitmap.get(i).copied().unwrap_or(false);
        if !is_null {
            flat.extend(row.iter().cloned());
        }
        offsets.push(flat.len() as u32);
    }
    // enc 特有 = offsets varint 差分（与 var 车道同款 base+delta）
    let mut spec = Vec::new();
    let base = offsets[0];
    spec.extend_from_slice(&base.to_le_bytes());
    let mut prev = base;
    for &o in &offsets[1..] {
        let d = o.wrapping_sub(prev);
        write_varint(&mut spec, d);
        prev = o;
    }
    Some((spec, flat))
}

/// STRUCT：返回 (enc 特有=字段名节, 子列值按字段分组)。
/// 字段序以首非 null 行为准；后续行字段不齐 → None（写入方同构责任，此处硬校验）
pub(crate) fn try_struct_raw(
    t: &crate::columnar_store::types::TypedColumn,
    null_bitmap: &[bool],
) -> Option<(Vec<String>, Vec<Vec<ColumnValue>>)> {
    use crate::columnar_store::types::TypedColumn;
    let TypedColumn::Struct(rows) = t else {
        return None;
    };
    let n = rows.len();
    let field_names: Vec<String> = rows
        .iter()
        .enumerate()
        .find(|(i, r)| !null_bitmap.get(*i).copied().unwrap_or(false) && !r.is_empty())
        .map(|(_, r)| r.iter().map(|(k, _)| k.clone()).collect())?;
    let fc = field_names.len();
    let mut cols: Vec<Vec<ColumnValue>> = vec![Vec::new(); fc];
    for (i, row) in rows.iter().enumerate() {
        let is_null = null_bitmap.get(i).copied().unwrap_or(false);
        if is_null || row.is_empty() {
            for c in cols.iter_mut() {
                c.push(ColumnValue::Null);
            }
            continue;
        }
        if row.len() != fc {
            return None; // 字段不齐（写入方同构责任）
        }
        for (c, (_, v)) in cols.iter_mut().zip(row.iter()) {
            c.push(v.clone());
        }
    }
    Some((field_names, cols))
}

/// varint 写（LEB128；嵌套 offsets 差分与 var 车道共用语义——
/// varint_offsets 内部产的写侧对应）
/// varint 读（LEB128；≤5 B；越界/超长 Err）
pub(crate) fn read_varint(data: &[u8]) -> io::Result<(u32, usize)> {
    let mut v: u32 = 0;
    let mut shift = 0u32;
    for (i, &b) in data.iter().take(5).enumerate() {
        v |= ((b & 0x7F) as u32) << shift;
        if b & 0x80 == 0 {
            return Ok((v, i + 1));
        }
        shift += 7;
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "v5 varint malformed",
    ))
}

pub(crate) fn write_varint(buf: &mut Vec<u8>, mut v: u32) {
    loop {
        let b = (v & 0x7F) as u8;
        v >>= 7;
        if v == 0 {
            buf.push(b);
            break;
        }
        buf.push(b | 0x80);
    }
}

/// FLOAT_XOR 帧的 phys → 位宽（附录 B：F64=1/8B、F32=17/4B）
pub(crate) fn phys_width_for_xor(phys: u8) -> io::Result<u8> {
    match phys {
        1 => Ok(8),
        17 => Ok(4),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("v5 float_xor phys {phys} not float"),
        )),
    }
}
