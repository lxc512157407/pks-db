//! HLC 混合逻辑时钟 Proptest（pks-distributed，分布式正确性核心）。
//!
//! 被测：HlcTimestamp::encode/decode + HlcClock::now/observe（hlc.rs）。
//!
//! 属性：
//! 1. encode→decode 往返无损（12 位逻辑计数器截断域内）
//! 2. 单调性：同钟连续 now() 严格递增（HLC 因果性）
//! 3. observe 单调性：观察远程时钟后本地时间戳不回退
//!    （observe 结果 >= 观察前的本地 last 时间戳）
//! 4. 编码保序（域内）：a < b ⇒ encode(a) < encode(b)
//!    （txn_id 全序基础——乱序 = 因果倒置）
use pks_distributed::hlc::{HlcClock, HlcTimestamp};
use pks_distributed::types::NodeId;
use proptest::prelude::*;

proptest! {
    /// 属性 1：encode→decode 往返无损（logical 12 位域内）
    #[test]
    fn prop_hlc_roundtrip(physical in 0u64..(1 << 40), logical in 0u64..(1 << 12)) {
        let ts = HlcTimestamp { physical_ts: physical, logical };
        let decoded = HlcTimestamp::decode(ts.encode());
        prop_assert_eq!(decoded.physical_ts, physical);
        prop_assert_eq!(decoded.logical, logical);
    }

    /// 属性 2：单钟单调性——连续 now() 严格递增
    #[test]
    fn prop_now_monotonic(_seed in any::<u64>(), samples in 2usize..20) {
        let clock = HlcClock::new(NodeId(1));
        let mut prev = clock.now();
        for _ in 0..samples {
            let cur = clock.now();
            prop_assert!(cur > prev, "HLC now() 回退: {prev:?} -> {cur:?}");
            prev = cur;
        }
    }

    /// 属性 3：observe 后不回退——观察任意远程时间戳后，本地时钟 >= 本地前值
    #[test]
    fn prop_observe_no_regression(
        _seed in any::<u64>(),
        remote_physical in 0u64..(1 << 40),
        remote_logical in 0u64..(1 << 12),
    ) {
        let clock = HlcClock::new(NodeId(1));
        let before = clock.now();
        let remote = HlcTimestamp { physical_ts: remote_physical, logical: remote_logical };
        let after = clock.observe(remote);
        prop_assert!(after >= before,
            "observe 导致本地时钟回退: before={before:?} remote={remote:?} after={after:?}");
    }

    /// 属性 4：编码保序——时间戳全序传递到 txn_id（u64 编码）全序
    #[test]
    fn prop_encode_order_preserving(
        p1 in 0u64..(1 << 40), l1 in 0u64..(1 << 12),
        p2 in 0u64..(1 << 40), l2 in 0u64..(1 << 12),
    ) {
        let a = HlcTimestamp { physical_ts: p1, logical: l1 };
        let b = HlcTimestamp { physical_ts: p2, logical: l2 };
        if a < b {
            prop_assert!(a.encode() < b.encode(),
                "保序破坏: {a:?} < {b:?} 但 encode {} >= {}", a.encode(), b.encode());
        }
        // 编码可比较性本身（无 panic）
        let _ = a.encode().cmp(&b.encode());
    }
}
