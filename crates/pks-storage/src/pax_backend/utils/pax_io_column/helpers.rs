//! io 基础辅助（自 pax_io_column.rs 1:1 下沉）：eof/zstd/读写原语。

//! PAX 持久化：列级读取与反序列化

use super::super::pax_io::{
    CV_BOOL, CV_DECIMAL128, CV_FLOAT64, CV_INT64, CV_NULL, CV_STRING, ENC_TAG_V4_DICT,
    ENC_TAG_V4_FIXED, ENC_TAG_V4_VAR, ENC_TAG_V5_FORBP, PHYS_BOOL, PHYS_BYTES, PHYS_DATE,
    PHYS_DEC128, PHYS_F32, PHYS_F64, PHYS_I4, PHYS_I8, PHYS_I16, PHYS_I32, PHYS_I64, PHYS_IPV4,
    PHYS_IPV6, PHYS_JSON, PHYS_MAC, PHYS_POINT, PHYS_RECT, PHYS_STR, PHYS_TIME, PHYS_TIMESTAMP,
    PHYS_U8, PHYS_U16, PHYS_U32, PHYS_U64, PHYS_UUID,
};
use super::super::pax_io_read::{read_deleted_from_slice, read_keys_from_slice};
use crate::column_chunk_secure::open_column_chunk_if_secure;
use crate::columnar_store::types::TypedColumn;
use crate::columnar_store::{ColumnBlock, ColumnValue, Encoding};
use crate::pax_backend::pax_blocks::PaxBlock;
use crate::zone_map::ZoneMap;
use std::io::{self};

pub(crate) fn eof(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::UnexpectedEof, msg)
}

/// plan38 S4：zstd 解压上下文 thread_local 复用（见 read_region 文档）。
pub(crate) fn with_zstd_decompressor<T>(
    f: impl FnOnce(&mut zstd::bulk::Decompressor<'static>) -> io::Result<T>,
) -> io::Result<T> {
    thread_local! {
        static DECOMP: std::cell::RefCell<Option<zstd::bulk::Decompressor<'static>>> =
            const { std::cell::RefCell::new(None) };
    }
    DECOMP.with(|cell| {
        let mut g = cell.borrow_mut();
        // 用 insert 替代 expect：若为 None 则插入新建的 decompressor，返回 &mut 引用
        let decomp = match g.as_mut() {
            Some(d) => d,
            None => {
                let new_decomp = zstd::bulk::Decompressor::new()
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                g.insert(new_decomp)
            }
        };
        f(decomp)
    })
}

pub(crate) fn require_len(data: &[u8], pos: usize, len: usize, msg: &str) -> io::Result<()> {
    if pos.checked_add(len).is_some_and(|end| end <= data.len()) {
        Ok(())
    } else {
        Err(eof(msg))
    }
}

/// 取 pos..pos+len 子切片并推进游标（require_len + 裸切片合一，消除检查与使用分离）
pub(crate) fn take_slice<'a>(
    data: &'a [u8],
    pos: &mut usize,
    len: usize,
    msg: &str,
) -> io::Result<&'a [u8]> {
    let end = pos.checked_add(len).ok_or_else(|| eof(msg))?;
    let s = data.get(*pos..end).ok_or_else(|| eof(msg))?;
    *pos = end;
    Ok(s)
}

/// 取 pos 处单字节并推进游标
pub(crate) fn take_byte(data: &[u8], pos: &mut usize, msg: &str) -> io::Result<u8> {
    let b = *data.get(*pos).ok_or_else(|| eof(msg))?;
    *pos += 1;
    Ok(b)
}

/// 从 pos 读取 4 字节，边界安全（get 替代裸索引；checked_add 防范围回绕）
pub(crate) fn read_u32_from(data: &[u8], pos: &mut usize, msg: &str) -> io::Result<u32> {
    let end = pos.checked_add(4).ok_or_else(|| eof(msg))?;
    let slice: [u8; 4] = data
        .get(*pos..end)
        .and_then(|s| s.try_into().ok())
        .ok_or_else(|| eof(msg))?;
    *pos = end;
    Ok(u32::from_le_bytes(slice))
}

/// 从 pos 读取 8 字节，边界安全
pub(crate) fn read_u64_from(data: &[u8], pos: &mut usize, msg: &str) -> io::Result<u64> {
    let end = pos.checked_add(8).ok_or_else(|| eof(msg))?;
    let slice: [u8; 8] = data
        .get(*pos..end)
        .and_then(|s| s.try_into().ok())
        .ok_or_else(|| eof(msg))?;
    *pos = end;
    Ok(u64::from_le_bytes(slice))
}

// ========================================================================
// plan37 P0：列级并行解压（两阶段机制已随 enc 4/5 删除——BATCH1-🔴-6）
// ========================================================================
//
// 原两阶段法（阶段一列帧头解析 → 阶段二 rayon 并行 decompress enc 4/5 压缩列）
// 的服务对象只有 legacy COMP 帧。v4 帧的列内 region 自带 zstd 且 plan37.2 实测
// （Q1 投影分相）否决了"v4 帧入队 rayon 列级任务"：单帧 region 仅数十 KB，
// 每块一次 join 的调度开销超过并行收益（5653ms 劣于串行 3985ms）。并行在
// 调用方批级做（LazyChunkStream 批内多块 rayon），块内恒串行——两阶段机制
// 删除后本函数退化为逐列整帧解析的串行循环。
