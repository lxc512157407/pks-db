//! C-2 v5 块尾 GIN 节（2026-10-21）：JSON 键 GIN posting 随块落盘。
//!
//! 布局（追加在最后一个列帧之后、block_len 定界内，CRC 自然覆盖）：
//! ```text
//! [magic 4B][section_len u32（含 magic+自身）]
//! ([col_idx u32][payload_len u32][payload])* × N
//! payload = [entry_count u32] ([key_len u32][key bytes][pk_count u32][pks i64 × n])*
//! ```
//! magic 两形态（2026-10-21 深化②）：
//! - `GIN1`：entries 裸存（小节 <512B 或压缩负收益回退）。
//! - `GINZ`：entries 经 zstd（level 3，VAR 段同款口径）——
//!   `[raw_len u32][comp_len u32][zstd 流]`；posting 高度可压（键重复 +
//!   递增 PK 列表），大块收益显著。
//! - 写侧：仅当块内有 json_gin 标记列且 posting 非空才追加（未标记表字节面
//!   零变化）；键序排序输出（字节确定性，测试/对拍友好）。
//! - 读侧：`read_pax_block_v5_inner` / frame_cached 两条路径在帧循环后调用
//!   `parse_gin_tail`——块尾剩余字节非 GIN1/GINZ magic = 帧漂移（严格报错，
//!   与既有 `pos != block_end` 同口径）；命中列已带 posting（缓存命中）时只填缺位。
//! - 兼容：老格式（无尾节）读侧 `*pos == block_end` 直接放行；新代码读老文件
//!   无感。posting 缺位时调用方（load_blocks_v5 / 扫描 shell）按需 `compute_gin`
//!   兜底——序列化是**加速**不是正确性依赖（随列数据可确定性重建）。

use crate::columnar_store::block::GinPosting;
use std::collections::HashMap;
use std::io;

const GIN_MAGIC_RAW: [u8; 4] = *b"GIN1";
const GIN_MAGIC_ZSTD: [u8; 4] = *b"GINZ";
/// 压缩起投阈值（VAR 段同款：小节压缩头开销占比过高）
const GIN_ZSTD_MIN_LEN: usize = 512;

/// 编码单个 posting 为 payload 字节（键序排序，字节确定性）。
pub(crate) fn encode_gin_payload(g: &GinPosting) -> Vec<u8> {
    let mut keys: Vec<(&String, &Vec<i64>)> = g.key_to_pks.iter().collect();
    keys.sort_by(|a, b| a.0.cmp(b.0));
    let mut out = Vec::new();
    out.extend_from_slice(&(keys.len() as u32).to_le_bytes());
    for (k, pks) in keys {
        out.extend_from_slice(&(k.len() as u32).to_le_bytes());
        out.extend_from_slice(k.as_bytes());
        out.extend_from_slice(&(pks.len() as u32).to_le_bytes());
        for pk in pks {
            out.extend_from_slice(&pk.to_le_bytes());
        }
    }
    out
}

/// 解码 payload → GinPosting（与 encode 严格互逆；越界一律 InvalidData）。
pub(crate) fn decode_gin_payload(payload: &[u8]) -> io::Result<GinPosting> {
    let mut map: HashMap<String, Vec<i64>> = HashMap::new();
    let mut p = 0usize;
    let read_u32 = |p: usize| -> io::Result<u32> {
        payload
            .get(p..p + 4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "GIN tail payload truncated"))
    };
    let entry_count = read_u32(p)? as usize;
    p += 4;
    for _ in 0..entry_count {
        let key_len = read_u32(p)? as usize;
        p += 4;
        let key = payload
            .get(p..p + key_len)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "GIN tail key truncated"))?;
        let key = String::from_utf8(key.to_vec()).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "GIN tail key not UTF-8")
        })?;
        p += key_len;
        let pk_count = read_u32(p)? as usize;
        p += 4;
        let mut pks = Vec::with_capacity(pk_count.min(1 << 20));
        for _ in 0..pk_count {
            let pk = i64::from_le_bytes(
                payload
                    .get(p..p + 8)
                    .ok_or_else(|| {
                        io::Error::new(io::ErrorKind::InvalidData, "GIN tail pk truncated")
                    })?
                    .try_into()
                    .unwrap(),
            );
            p += 8;
            pks.push(pk);
        }
        map.insert(key, pks);
    }
    Ok(GinPosting { key_to_pks: map })
}

/// 块尾追加 GIN 节（写侧；无 posting 非空的标记列 = 零字节变化）。
///
/// entries 总字节 ≥512B 时 zstd 压缩（GINZ；负收益回退 GIN1 裸存——VAR 段同款）。
pub(crate) fn append_gin_tail(body: &mut Vec<u8>, block: &crate::pax_backend::pax_blocks::PaxBlock) {
    let entries: Vec<(u32, Vec<u8>)> = block
        .columns
        .iter()
        .enumerate()
        .filter_map(|(idx, col)| {
            col.gin
                .as_ref()
                .filter(|g| !g.is_empty())
                .map(|g| (idx as u32, encode_gin_payload(g)))
        })
        .collect();
    if entries.is_empty() {
        return; // 无 GIN 块：字节面零变化（绝大多数表）
    }

    // entries 区字节流（两种 magic 共用布局）
    let mut entries_buf = Vec::new();
    for (ci, payload) in entries {
        entries_buf.extend_from_slice(&ci.to_le_bytes());
        entries_buf.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        entries_buf.extend_from_slice(&payload);
    }

    // zstd 选择性压缩：阈值上试压，负收益回退裸存（VAR 段口径）
    let zstd_body: Option<Vec<u8>> = if entries_buf.len() >= GIN_ZSTD_MIN_LEN {
        match zstd::bulk::compress(&entries_buf, 3) {
            Ok(comp) if comp.len() < entries_buf.len() => {
                // [raw_len u32][comp_len u32][zstd 流]——读侧按 raw_len 校验
                let mut out = Vec::with_capacity(comp.len() + 8);
                out.extend_from_slice(&(entries_buf.len() as u32).to_le_bytes());
                out.extend_from_slice(&(comp.len() as u32).to_le_bytes());
                out.extend_from_slice(&comp);
                Some(out)
            }
            _ => None,
        }
    } else {
        None
    };

    let (magic, section_body) = match zstd_body {
        Some(b) => (GIN_MAGIC_ZSTD, b),
        None => (GIN_MAGIC_RAW, entries_buf),
    };

    body.extend_from_slice(&magic);
    let len_pos = body.len();
    body.extend_from_slice(&0u32.to_le_bytes()); // section_len 占位
    let data_start = body.len();
    body.extend_from_slice(&section_body);
    let section_len = (body.len() - data_start + 8) as u32;
    body[len_pos..len_pos + 4].copy_from_slice(&section_len.to_le_bytes());
}

/// 解析 entries 区（裸/解压后同布局）→ 回填列 posting。
fn parse_gin_entries(
    entries: &[u8],
    block_end: usize,
    columns: &mut [crate::columnar_store::block::ColumnBlock],
) -> io::Result<()> {
    let mut p = 0usize;
    let end = entries.len();
    while p < end {
        if end - p < 8 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "v5 GIN tail entry header truncated",
            ));
        }
        let col_idx = u32::from_le_bytes(entries[p..p + 4].try_into().unwrap()) as usize;
        let payload_len = u32::from_le_bytes(entries[p + 4..p + 8].try_into().unwrap()) as usize;
        p += 8;
        if end - p < payload_len {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "v5 GIN tail payload truncated",
            ));
        }
        let posting = decode_gin_payload(&entries[p..p + payload_len])?;
        p += payload_len;
        if let Some(col) = columns.get_mut(col_idx) {
            if col.gin.is_none() {
                col.gin = Some(posting);
            }
        }
    }
    let _ = block_end;
    Ok(())
}

/// 块尾 GIN 节解析（读侧；两条块读取路径共用）。
///
/// - `*pos == block_end`：无尾节（老格式/未标记表）→ 放行。
/// - 尾节存在但 magic 非 GIN1/GINZ 或长度不闭合 → 严格报错（与帧漂移同口径，
///   防静默错位）。
/// - 命中列已带 posting（缓存命中路径）时**不覆盖**——只填缺位。
pub(crate) fn parse_gin_tail(
    body: &[u8],
    pos: &mut usize,
    block_end: usize,
    columns: &mut [crate::columnar_store::block::ColumnBlock],
) -> io::Result<()> {
    if *pos == block_end {
        return Ok(());
    }
    let magic_ok = block_end - *pos >= 8
        && (body[*pos..*pos + 4] == GIN_MAGIC_RAW || body[*pos..*pos + 4] == GIN_MAGIC_ZSTD);
    if !magic_ok {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "v5 block frame drift: consumed {pos} != block_end {block_end} (no GIN tail magic)"
            ),
        ));
    }
    let section_len = u32::from_le_bytes(body[*pos + 4..*pos + 8].try_into().unwrap()) as usize;
    if section_len < 8 || *pos + section_len != block_end {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("v5 GIN tail section_len {section_len} does not close block"),
        ));
    }
    let entries: std::borrow::Cow<[u8]> = if body[*pos..*pos + 4] == GIN_MAGIC_ZSTD {
        // GINZ：[raw_len u32][comp_len u32][zstd 流]
        let hdr = &body[*pos + 8..block_end];
        if hdr.len() < 8 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "v5 GINZ header truncated",
            ));
        }
        let raw_len = u32::from_le_bytes(hdr[0..4].try_into().unwrap()) as usize;
        let comp_len = u32::from_le_bytes(hdr[4..8].try_into().unwrap()) as usize;
        if hdr.len() < 8 + comp_len {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "v5 GINZ payload truncated",
            ));
        }
        let raw = super::lanes::with_v5_zstd(|dc| {
            dc.decompress(&hdr[8..8 + comp_len], raw_len)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("v5 GINZ: {e}")))
        })?;
        if raw.len() != raw_len {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("v5 GINZ raw_len mismatch: got {} want {raw_len}", raw.len()),
            ));
        }
        std::borrow::Cow::Owned(raw)
    } else {
        std::borrow::Cow::Borrowed(&body[*pos + 8..block_end])
    };
    parse_gin_entries(&entries, block_end, columns)?;
    *pos = block_end;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::columnar_store::{ColumnBlock, ColumnValue};

    #[test]
    fn payload_roundtrip() {
        let mut g = GinPosting::empty();
        g.key_to_pks.insert("a".into(), vec![1, 2, 3]);
        g.key_to_pks.insert("b".into(), vec![7]);
        let bytes = encode_gin_payload(&g);
        let back = decode_gin_payload(&bytes).unwrap();
        assert_eq!(back.key_to_pks.len(), 2);
        assert_eq!(back.query("a"), &[1, 2, 3]);
        assert_eq!(back.query("b"), &[7]);
        assert_eq!(back.query("zzz"), &[] as &[i64]);
    }

    #[test]
    fn payload_truncated_rejected() {
        let g = GinPosting {
            key_to_pks: [("k".to_string(), vec![1i64])].into_iter().collect(),
        };
        let bytes = encode_gin_payload(&g);
        assert!(decode_gin_payload(&bytes[..bytes.len() - 4]).is_err());
    }

    #[test]
    fn tail_append_parse_roundtrip() {
        let mut block = crate::pax_backend::pax_blocks::PaxBlock::new(2);
        block.row_count = 2;
        block.keys = vec![10, 20];
        block.columns[0].push(ColumnValue::Json(br#"{"a":1}"#.to_vec()));
        block.columns[0].push(ColumnValue::Json(br#"{"b":2}"#.to_vec()));
        block.columns[0].row_count = 2;
        block.columns[0].finalize();
        block.columns[0].compute_gin(&block.keys);
        // 列 1 不建 posting

        let mut body = Vec::new();
        append_gin_tail(&mut body, &block);
        assert!(!body.is_empty(), "有 posting 块应产出尾节");

        let mut decoded = vec![ColumnBlock::empty(), ColumnBlock::empty()];
        let mut pos = 0usize;
        let block_end = body.len();
        parse_gin_tail(&body, &mut pos, block_end, &mut decoded).unwrap();
        assert_eq!(pos, block_end);
        let g = decoded[0].gin.as_ref().unwrap();
        assert_eq!(g.query("a"), &[10]);
        assert_eq!(g.query("b"), &[20]);
        assert!(decoded[1].gin.is_none(), "无 posting 列不应被填");
    }

    #[test]
    fn tail_absent_passthrough() {
        let mut decoded = vec![ColumnBlock::empty()];
        let mut pos = 0usize;
        parse_gin_tail(&[], &mut pos, 0, &mut decoded).unwrap();
        assert!(decoded[0].gin.is_none());
    }

    #[test]
    fn tail_bad_magic_rejected() {
        let body = *b"XXXX\x04\x00\x00\x00";
        let mut decoded = vec![ColumnBlock::empty()];
        let mut pos = 0usize;
        assert!(parse_gin_tail(&body, &mut pos, body.len(), &mut decoded).is_err());
    }

    /// GINZ 路径：posting 超阈值 → zstd 压缩落盘 → 读侧解压回填（内容等价）。
    #[test]
    fn tail_zstd_variant_roundtrip() {
        let mut block = crate::pax_backend::pax_blocks::PaxBlock::new(1);
        block.row_count = 1;
        block.keys = vec![1];
        let mut col = ColumnBlock::empty();
        col.push(ColumnValue::Json(br#"{"k":1}"#.to_vec()));
        col.row_count = 1;
        col.finalize();
        // 600 个不同键，键值列表足够大以超 512B 阈值
        {
            let g = col.gin.get_or_insert_with(GinPosting::empty);
            for i in 0..600u64 {
                g.key_to_pks.insert(format!("col_{i:04}_key"), vec![i as i64, 1000 + i as i64]);
            }
        }
        block.columns[0] = col;

        let mut body = Vec::new();
        append_gin_tail(&mut body, &block);
        assert_eq!(&body[0..4], b"GINZ", "大节应走 zstd 变体");
        let mut decoded = vec![ColumnBlock::empty()];
        let mut pos = 0usize;
        parse_gin_tail(&body, &mut pos, body.len(), &mut decoded).unwrap();
        assert_eq!(pos, body.len());
        let g = decoded[0].gin.as_ref().unwrap();
        assert_eq!(g.key_to_pks.len(), 600, "解压后 600 键全回填");
        assert_eq!(g.query("col_0599_key"), &[599, 1599]);
    }

    /// 小 posting 走裸存（GIN1），与既有测试同路径不回归。
    #[test]
    fn tail_small_posting_stays_raw() {
        let mut block = crate::pax_backend::pax_blocks::PaxBlock::new(1);
        block.row_count = 1;
        block.keys = vec![1];
        let mut col = ColumnBlock::empty();
        col.push(ColumnValue::Json(br#"{"a":1}"#.to_vec()));
        col.row_count = 1;
        col.finalize();
        block.columns[0] = col;
        block.columns[0].compute_gin(&block.keys);
        let mut body = Vec::new();
        append_gin_tail(&mut body, &block);
        assert_eq!(&body[0..4], b"GIN1", "小节应裸存");
    }

    /// 端到端 roundtrip：write_pax_block_v5（含尾节）→ read_pax_block_v5_from_slice
    /// → col.gin 直接来自盘上节（非 compute 重建），consumed 闭合。
    #[test]
    fn block_write_read_gin_roundtrip() {
        use crate::pax_backend::pax_blocks::PaxBlock;
        use crate::pax_backend::utils::pax_io_v5::{
            read_pax_block_v5_from_slice, write_pax_block_v5,
        };

        let mut block = PaxBlock::new(2);
        block.row_count = 3;
        block.keys = vec![100, 200, 300];
        for (i, json) in [
            br#"{"a":1,"b":2}"#.as_slice(),
            br#"{"a":3}"#.as_slice(),
            br#"{"b":5}"#.as_slice(),
        ]
        .into_iter()
        .enumerate()
        {
            block.columns[0].push(ColumnValue::Json(json.to_vec()));
            block.columns[1].push(ColumnValue::I64(i as i64));
        }
        for col in block.columns.iter_mut() {
            col.row_count = 3;
            col.finalize();
        }
        block.columns[0].compute_gin(&block.keys);

        let mut buf = Vec::new();
        write_pax_block_v5(&mut buf, &block).unwrap();
        let (read, consumed) =
            read_pax_block_v5_from_slice(&buf, 2, None).unwrap();
        assert_eq!(consumed, buf.len(), "块长闭合（尾节计入 block_len）");
        // posting 来自盘上节：内容与建侧一致
        let g = read.columns[0].gin.as_ref().expect("盘载应带 GIN posting");
        assert_eq!(g.query("a"), &[100, 200]);
        assert_eq!(g.query("b"), &[100, 300]);
        assert!(read.columns[1].gin.is_none(), "未建 posting 列不带尾节条目");
    }
}
