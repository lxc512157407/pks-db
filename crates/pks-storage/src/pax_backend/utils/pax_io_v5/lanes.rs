//! v5 编码 lane 统计与观测面（自 pax_io_v5.rs 1:1 下沉）。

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
use super::{
    ENC_V5_DICT, ENC_V5_FIXED, ENC_V5_FLOAT_XOR, ENC_V5_FORBP, ENC_V5_FSST, ENC_V5_LIST,
    ENC_V5_STRUCT, ENC_V5_VAR, ENC_V5_VECTOR,
};

// ============================================================================
// 常量（与 pks-format/constants.rs 同值——跨实现对拍由参考读侧保证；
// pks-storage 热路径不引 pks-format 类型，只引数值常量时以静态断言对齐）
// ============================================================================

/// 车道索引（数组下标即 as usize；dump 顺序即此序）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum V5Lane {
    Fixed = 0,
    Var = 1,
    Forbp = 2,
    Dict = 3,
    FloatXor = 4,
    Fsst = 5,
    Vector = 6,
    List = 7,
    Struct = 8,
}

const V5_LANE_COUNT: usize = 9;

static LANE_HITS: [AtomicU64; V5_LANE_COUNT] = [
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
];
static LANE_ROWS: [AtomicU64; V5_LANE_COUNT] = [
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
];
static LANE_BYTES_OUT: [AtomicU64; V5_LANE_COUNT] = [
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
];
static LANE_BYTES_RAW: [AtomicU64; V5_LANE_COUNT] = [
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
];

/// 压缩开关（默认开；冻结核心对拍测试临时关闭——见 v5_crosscheck_tests）。
/// 环境变量 PKS_VAR_ZSTD=0 亦可关（A/B 探针/降级逃生门，try_zstd_var 入口读）——
/// SF=2 实测解码占单线程墙钟 88-93%，CPU 瓶颈下压缩的 I/O 收益可能被解压 CPU 吃掉。
pub(crate) static VAR_ZSTD_ENABLED: AtomicBool = AtomicBool::new(true);

/// 开关互斥锁：guard（关）与 contract 测试（要求开）串行化——并行测试下
/// 避免 contract 撞上他人持有的关闭窗口（真实翻车：flags 0x00 断言失败）
pub(crate) static VAR_ZSTD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// 对拍 guard：临时关闭 VAR 压缩（冻结核心对拍不含扩展位；参考读侧
/// VarZstdUnsupported），持锁 + drop 自动恢复（panic 安全）
pub(crate) struct VarZstdOff {
    _guard: std::sync::MutexGuard<'static, ()>,
}
impl VarZstdOff {
    pub(crate) fn new() -> Self {
        let guard = VAR_ZSTD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        VAR_ZSTD_ENABLED.store(false, Ordering::Relaxed);
        VarZstdOff { _guard: guard }
    }
}
impl Drop for VarZstdOff {
    fn drop(&mut self) {
        VAR_ZSTD_ENABLED.store(true, Ordering::Relaxed);
    }
}

/// VAR 数据段 zstd 选择性压缩：产出 [raw_len u32][comp_len u32][zstd 流]。
/// 小段（<512B）与负收益（压不下去）原样返回（false = 未压，走旧格式）。
/// 二十七期：v5 VAR 读侧 zstd 解压上下文 thread_local 复用（v4 侧
/// with_zstd_decompressor 的 v5 对应件——此前 v5 接线漏了，每次裸调用
/// 新建 DCtx）。rayon 并行解码各线程独立一份，无争抢。
pub(crate) fn with_v5_zstd<T>(
    f: impl FnOnce(&mut zstd::bulk::Decompressor<'static>) -> io::Result<T>,
) -> io::Result<T> {
    thread_local! {
        static DECOMP: std::cell::RefCell<Option<zstd::bulk::Decompressor<'static>>> =
            const { std::cell::RefCell::new(None) };
    }
    DECOMP.with(|cell| {
        let mut g = cell.borrow_mut();
        let decomp = match g.as_mut() {
            Some(d) => d,
            None => {
                let nd = zstd::bulk::Decompressor::new()
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                g.insert(nd)
            }
        };
        f(decomp)
    })
}

pub(crate) fn try_zstd_var(data: Vec<u8>) -> (Vec<u8>, bool) {
    // PKS_VAR_ZSTD=0 逃生门（写侧；读侧按帧 flags 位分派，旧帧不受影响）
    if std::env::var("PKS_VAR_ZSTD").as_deref() == Ok("0") {
        return (data, false);
    }
    if data.len() < 512 || !VAR_ZSTD_ENABLED.load(Ordering::Relaxed) {
        return (data, false);
    }
    match zstd::bulk::compress(&data, 3) {
        Ok(c) if c.len() + 8 < data.len() => {
            let mut out = Vec::with_capacity(8 + c.len());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(c.len() as u32).to_le_bytes());
            out.extend_from_slice(&c);
            (out, true)
        }
        _ => (data, false),
    }
}

// ============================================================================
// v5 解码计时仪表（BATCH-15 性能埋点）：read_pax_block_v5 全程（块解析 +
// 列解码 + VAR 解压）。查询耗时分解 = 总时长 vs decode vs DF/Arrow 差值。
// ============================================================================
pub(crate) static V5_DECODE_NS: AtomicU64 = AtomicU64::new(0);
pub(crate) static V5_DECODE_CALLS: AtomicU64 = AtomicU64::new(0);

/// 解码仪表快照（调用次数, 累计纳秒）——bench 每查询前后差值即该查询解码开销
pub fn v5_decode_snapshot() -> (u64, u64) {
    (
        V5_DECODE_CALLS.load(Ordering::Relaxed),
        V5_DECODE_NS.load(Ordering::Relaxed),
    )
}

fn v5_lane_of_enc_tag(tag: u8) -> Option<V5Lane> {
    match tag {
        ENC_V5_FIXED => Some(V5Lane::Fixed),
        ENC_V5_VAR => Some(V5Lane::Var),
        ENC_V5_FORBP => Some(V5Lane::Forbp),
        ENC_V5_DICT => Some(V5Lane::Dict),
        ENC_V5_FLOAT_XOR => Some(V5Lane::FloatXor),
        ENC_V5_FSST => Some(V5Lane::Fsst),
        ENC_V5_VECTOR => Some(V5Lane::Vector),
        ENC_V5_LIST => Some(V5Lane::List),
        ENC_V5_STRUCT => Some(V5Lane::Struct),
        _ => None,
    }
}

/// 车道计数（build_v5_frame 车道 match 结束后调用，一处覆盖全部车道）
pub(crate) fn v5_lane_record(enc_tag: u8, rows: usize, bytes_out: usize, width: u8) {
    if let Some(lane) = v5_lane_of_enc_tag(enc_tag) {
        let i = lane as usize;
        LANE_HITS[i].fetch_add(1, Ordering::Relaxed);
        LANE_ROWS[i].fetch_add(rows as u64, Ordering::Relaxed);
        LANE_BYTES_OUT[i].fetch_add(bytes_out as u64, Ordering::Relaxed);
        LANE_BYTES_RAW[i].fetch_add(rows as u64 * width as u64, Ordering::Relaxed);
    }
}

/// 仪表快照（车道名, 列数, 行数, 产出字节, 原始估算字节）
pub fn v5_lane_snapshot() -> Vec<(&'static str, u64, u64, u64, u64)> {
    const NAMES: [&str; V5_LANE_COUNT] = [
        "FIXED",
        "VAR",
        "FORBP",
        "DICT",
        "FLOAT_XOR",
        "FSST",
        "VECTOR",
        "LIST",
        "STRUCT",
    ];
    (0..V5_LANE_COUNT)
        .map(|i| {
            (
                NAMES[i],
                LANE_HITS[i].load(Ordering::Relaxed),
                LANE_ROWS[i].load(Ordering::Relaxed),
                LANE_BYTES_OUT[i].load(Ordering::Relaxed),
                LANE_BYTES_RAW[i].load(Ordering::Relaxed),
            )
        })
        .collect()
}

/// 二十七期 VAR 区级仪表：offsets/validity/zstd/构造 四段耗时（进程级）
pub static V5_VAR_SEG_NS: [AtomicU64; 4] = [
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
];

/// 区级快照：(offsets, validity, zstd, build) ns
pub fn v5_var_seg_snapshot() -> [u64; 4] {
    [
        V5_VAR_SEG_NS[0].load(Ordering::Relaxed),
        V5_VAR_SEG_NS[1].load(Ordering::Relaxed),
        V5_VAR_SEG_NS[2].load(Ordering::Relaxed),
        V5_VAR_SEG_NS[3].load(Ordering::Relaxed),
    ]
}

// 逐车道【解码】计时（读路径；与上面的写入侧车道仪表正交）——
// LANE_DECODE_NS[i] = 该车道列帧解码累计纳秒（含解压/位解包/值物化）。
static LANE_DECODE_NS: [AtomicU64; V5_LANE_COUNT] = [
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
];
static LANE_DECODE_CALLS: [AtomicU64; V5_LANE_COUNT] = [
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
];

/// 读路径逐车道解码计时记录（列帧解码后调用）。
pub(crate) fn v5_lane_decode_record(enc_tag: u8, ns: u64) {
    if let Some(lane) = v5_lane_of_enc_tag(enc_tag) {
        let i = lane as usize;
        LANE_DECODE_NS[i].fetch_add(ns, Ordering::Relaxed);
        LANE_DECODE_CALLS[i].fetch_add(1, Ordering::Relaxed);
    }
}

/// 逐车道解码计时快照（车道名, 调用次数, 累计纳秒）——S1b 向量化排刀依据
pub fn v5_lane_decode_snapshot() -> Vec<(&'static str, u64, u64)> {
    const NAMES: [&str; V5_LANE_COUNT] = [
        "FIXED",
        "VAR",
        "FORBP",
        "DICT",
        "FLOAT_XOR",
        "FSST",
        "VECTOR",
        "LIST",
        "STRUCT",
    ];
    (0..V5_LANE_COUNT)
        .map(|i| {
            (
                NAMES[i],
                LANE_DECODE_CALLS[i].load(Ordering::Relaxed),
                LANE_DECODE_NS[i].load(Ordering::Relaxed),
            )
        })
        .collect()
}

/// 逐车道解码耗时分布表（人类可读；按累计 ns 降序）
pub fn v5_lane_decode_dump() -> String {
    let snap = v5_lane_decode_snapshot();
    let total: u64 = snap.iter().map(|s| s.2).sum();
    let mut rows: Vec<(&&str, &u64, &u64)> = snap.iter().map(|s| (&s.0, &s.1, &s.2)).collect();
    rows.sort_by(|a, b| b.2.cmp(a.2));
    let mut out = String::from(
        "v5 lane decode: lane  calls  decode_ms  us_per_frame  share
",
    );
    for (name, calls, ns) in rows {
        if *ns == 0 {
            continue;
        }
        out.push_str(&format!(
            "  {:<10} {:>8} {:>10.1} {:>12.2} {:>6.1}%
",
            name,
            calls,
            *ns as f64 / 1e6,
            *ns as f64 / *calls as f64 / 1000.0,
            *ns as f64 / total as f64 * 100.0
        ));
    }
    out.push_str(&format!(
        "  {:<10} {:>8} {:>10.1}
",
        "TOTAL",
        "",
        total as f64 / 1e6
    ));
    out
}

/// 人类可读分布表（bench / 诊断入口；压缩率仅定宽车道有口径，变宽标 N/A）
pub fn v5_lane_dump() -> String {
    let mut out = String::from(
        "v5 lane stats: lane        cols      rows      bytes_out  bytes_raw  ratio
",
    );
    for (name, hits, rows, out_b, raw_b) in v5_lane_snapshot() {
        let ratio = if raw_b > 0 {
            format!("{:.2}", raw_b as f64 / out_b.max(1) as f64)
        } else {
            "N/A".to_string()
        };
        out.push_str(&format!(
            "  {name:<10} {hits:>8} {rows:>9} {out_b:>10} {raw_b:>10}  {ratio}
"
        ));
    }
    out
}
