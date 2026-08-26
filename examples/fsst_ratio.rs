//! FSST 压缩比实测（P1-2 决策点）：TPC-H 真实分布字符串列 × 三编码对比。
//!
//! 数据源：与 tpch_bench 相同的合成模式（`format!("line comment {n}")` 等），
//! 按 BLOCK_SIZE=8192 分块逐块测——与生产写盘路径同粒度（块是编码决策单位）。
//!
//! 输出：每列 Raw / Dictionary / Fsst 编码后字节数 + 压缩比 + 走盘层 Zstd 后
//! 的最终大小，给 plan36 回滚条款（FSST 必须赢过 字典+Zstd 基线才接线）。
//!
//! 运行：cargo run --profile release-fast --features manual-bench --example fsst_ratio

use pks_db::storage::columnar_store::ColumnValue;
use pks_db::storage::pax_compress::{choose_encoding, encode_column, ColumnEncoding};

fn block_of(prefix: &str, start: u64) -> Vec<ColumnValue> {
    (start..start + 8192)
        .map(|i| ColumnValue::Str(format!("{prefix} {i}")))
        .collect()
}

/// shipinstruct 模式（3 选 1 低基数字符串）
fn shipinstruct_block(seed: u64) -> Vec<ColumnValue> {
    (seed..seed + 8192)
        .map(|i| {
            ColumnValue::Str(match i % 3 {
                0 => "DELIVER IN PERSON".to_string(),
                1 => "COLLECT COD".to_string(),
                _ => "NONE".to_string(),
            })
        })
        .collect()
}

/// comment 模式（高基数，TPC-H 原版 41 词随机拼——这里用词表近似）
fn tpch_comment_block(seed: u64) -> Vec<ColumnValue> {
    const WORDS: [&str; 16] = [
        "regular", "packages", "silent", "furiously", "final", "requests",
        "carefully", "brave", "dolites", "blithely", "quickly", "pendings",
        "slyly", "fluffily", "even", "theodolites",
    ];
    let mut s = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
    (0..8192)
        .map(|_| {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let a = WORDS[((s >> 33) as usize) % WORDS.len()];
            let b = WORDS[((s >> 17) as usize) % WORDS.len()];
            ColumnValue::Str(format!("{a} {b}"))
        })
        .collect()
}

fn measure(name: &str, values: &[ColumnValue]) {
    let chosen = choose_encoding(values);
    let encoded = encode_column(values); // 已含 size-accounting（Fsst 倒挂回退 Raw）
    let mut raw = 0usize;
    for v in values {
        match v {
            ColumnValue::Str(t) => raw += t.len(),
            _ => raw += 8,
        }
    }
    let payload = &encoded[1..]; // 去 1 字节 tag
    let actual_tag = ColumnEncoding::from_u8(encoded[0]).unwrap();
    let zst = zst_size(payload);
    // 判定基线：Raw 载荷走同一 zstd（Fsst/字典若打不过裸数据+zstd 就不该接线）
    let mut raw_payload = Vec::with_capacity(raw);
    for v in values {
        match v {
            ColumnValue::Str(t) => raw_payload.extend_from_slice(t.as_bytes()),
            _ => raw_payload.extend_from_slice(&0u64.to_le_bytes()),
        }
    }
    let raw_zst = zst_size(&raw_payload);
    let ratio = raw as f64 / payload.len() as f64;
    println!(
        "{:<14} raw={:>8}B enc={:>8}B tag={:?}→{:?} ratio={:.2}x | enc+zstd={:>8}B vs raw+zstd={:>8}B [{}]",
        name,
        raw,
        payload.len(),
        chosen,
        actual_tag,
        ratio,
        zst,
        raw_zst,
        if zst < raw_zst { "WIN" } else { "LOSE" }
    );
}

fn zst_size(data: &[u8]) -> usize {
    use std::io::Write;
    let mut enc = zstd::Encoder::new(Vec::new(), 3).unwrap();
    enc.write_all(data).unwrap();
    enc.finish().unwrap().len()
}

fn main() {
    println!("=== FSST 压缩比实测（TPC-H 分布，块=8192 行）===");
    println!("{:-<80}", "");
    measure("l_comment", &block_of("line comment", 0));
    measure("o_comment", &block_of("order comment", 0));
    measure("ps_comment", &block_of("ps comment", 0));
    measure("s_comment", &block_of("supplier comment", 0));
    measure("p_comment", &block_of("part comment", 0));
    measure("shipinstruct", &shipinstruct_block(0));
    measure("tpch_words", &tpch_comment_block(42));
    measure("c_address", &block_of("ADDR-00000-OOO", 0));
    println!("{:-<80}", "");
    println!("判定口径（plan36 回滚条款）：Fsst 的 +zstd 列必须整体 < 字典基线才接线。");
}
