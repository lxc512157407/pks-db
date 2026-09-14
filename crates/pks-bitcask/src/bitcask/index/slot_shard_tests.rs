//! index/slot.rs + index/shard.rs 补测（slot 16%、shard 1%）
//! Seqlock 槽位读写、分片 probe 探测序列、load_factor。

use crate::bitcask::index::shard::ShardInner;
use crate::bitcask::index::slot::{h2, Slot};

mod slot_tests {
    use super::*;

    #[test]
    fn h2_takes_top_byte() {
        assert_eq!(h2(0xFF00_0000_0000_0000), 0xFF);
        assert_eq!(h2(0x0000_0000_0000_00AB), 0x00);
        assert_eq!(h2(u64::MAX), 0xFF);
    }

    /// 空 slot 读出 EMPTY 态快照
    #[test]
    fn empty_slot_read() {
        let slot = Slot::new();
        let snap = slot.read().expect("空槽 seqlock 偶数态应可读");
        assert_eq!(snap.state, 0); // STATE_EMPTY
        assert_eq!(snap.hash, 0);
        assert_eq!(snap.offset, 0);
    }

    /// seqlock 写入：acquire → 改字段 → release → 读到新值
    #[test]
    fn write_then_read_sees_update() {
        let slot = Slot::new();
        let original = slot.acquire_write();
        slot.h2.store(0xAB, std::sync::atomic::Ordering::Release);
        slot.hash.store(0x1234, std::sync::atomic::Ordering::Release);
        slot.offset.store(0x5678, std::sync::atomic::Ordering::Release);
        slot.release_write(original);

        let snap = slot.read().expect("写后应可读");
        assert_eq!(snap.h2, 0xAB);
        assert_eq!(snap.hash, 0x1234);
        assert_eq!(snap.offset, 0x5678);
    }

    /// 读侧退避：并发写期间 read_with_backoff 最终返回一致快照（单线程模拟）
    #[test]
    fn read_with_backoff_stable_when_idle() {
        let slot = Slot::new();
        let s1 = slot.read_with_backoff();
        let s2 = slot.read_with_backoff();
        assert_eq!((s1.state, s1.h2, s1.hash, s1.offset), (s2.state, s2.h2, s2.hash, s2.offset),
            "空闲时快照应稳定一致");
    }
}

mod shard_tests {
    use super::*;

    #[test]
    fn load_factor_and_mask() {
        let inner = ShardInner::new(1024);
        let mask = inner.mask();
        assert_eq!(mask, 1023, "capacity=1024 → mask=1023");
        let lf0 = inner.load_factor();
        assert_eq!(lf0, 0.0, "空分片 load_factor=0");
    }

    /// probe 序列：对同一 hash 探测出的槽位索引在容量范围内
    #[test]
    fn probe_iter_yields_in_bounds() {
        let inner = ShardInner::new(64);
        let hash = 0xDEAD_BEEF_1234_5678;
        let mut iter = inner.probe(hash);
        let mut count = 0;
        while let Some(idx) = iter.next() {
            assert!(idx < 64, "probe 槽位 {} 越界", idx);
            count += 1;
            if count >= 8 {
                break; // 探测序列足够长即可
            }
        }
        assert!(count > 0, "probe 应产出至少一个候选槽位");
    }

    /// overflow 表互斥访问
    #[test]
    fn overflow_guard_accessible() {
        let inner = ShardInner::new(16);
        {
            let _guard = inner.overflow();
        }
        // 二次获取（无死锁）
        let _guard2 = inner.overflow();
    }
}
