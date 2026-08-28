//! Fuzz target: pks-distributed HLC 与 W3C traceparent 解析
//!
//! 覆盖两个跨节点数据入口：
//! 1. `HlcTimestamp::decode`——u64 编码的混合逻辑时钟（Raft 复制面），
//!    含 encode→decode 往返不变式
//! 2. `parse_traceparent`——W3C Trace Context 头（畸形头不得 panic；
//!    解析成功 ⇒ hex 字段长度必然合规的结构不变式）
//!
//! 运行（需 libFuzzer + nightly）：
//!   cargo +nightly fuzz run distributed_parse_fuzz -- -runs=10000

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_distributed::hlc::HlcTimestamp;
use pks_distributed::w3c_trace::parse_traceparent;

fuzz_target!(|data: &[u8]| {
    // 1. HLC u64 解码：任意 u64 必须可解码（无损位拆分）
    if data.len() >= 8 {
        let mut b = [0u8; 8];
        b.copy_from_slice(&data[..8]);
        let encoded = u64::from_le_bytes(b);
        let ts = HlcTimestamp::decode(encoded);
        // 往返不变式：decode→encode 必须还原原值（纯位运算，无损）
        assert_eq!(
            ts.encode(),
            encoded,
            "HLC decode→encode 非无损: input={encoded:#x}"
        );
    }

    // 2. traceparent 头解析：不 panic；成功时 trace/span 必为全零或全非零是
    //    W3C 规范约束，此处验证基础结构不变式（长度由实现保证，这里防回归）
    if let Ok(s) = std::str::from_utf8(data) {
        if let Some((trace_id, span_id, _sampled)) = parse_traceparent(s) {
            // 结构不变式：全零 trace_id 违反 W3C 规范（实现若放行即 bug）
            assert!(
                trace_id != [0u8; 16],
                "全零 trace_id 被接受，违反 W3C 规范: {s:?}"
            );
            assert!(
                span_id != [0u8; 8],
                "全零 span_id 被接受，违反 W3C 规范: {s:?}"
            );
        }
    }
});
