//! Journal 跨生命周期重放 Proptest（pks-bitcask）。
//!
//! 被测：Journal::append / sync / 重新 open 后 recovery_scan 的重放完整性。
//! （存量 bitcask_journal_reader_tests 覆盖单生命周期扫描；此处补
//! "写 → drop → 重新 open → recovery_scan"跨生命周期的持久化不变式。）
//!
//! 属性（随机 payload 序列 × 两种 sync 策略）：
//! 1. 重放完整性：recovery_scan 恢复的 payload 序列 = 写入序列（顺序+内容逐字节相等）
//! 2. 帧对齐：恢复记录数 = 写入次数（无丢帧/无多帧）
//! 3. WriteThrough 策略下 drop 前 sync 与否不影响重放（每写即 fsync）

use pks_bitcask::bitcask::journal::{Journal, SyncPolicy};
use proptest::prelude::*;

fn arb_payloads() -> impl Strategy<Value = Vec<Vec<u8>>> {
    proptest::collection::vec(proptest::collection::vec(any::<u8>(), 0..64), 0..30)
}

proptest! {
    /// 属性 1+2：OnFlush（缓冲策略）— sync 后 drop 重开，重放序列逐字节相等
    #[test]
    fn prop_journal_replay_onflush(payloads in arb_payloads()) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("replay.journal");

        {
            let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();
            for p in &payloads {
                journal.append(p).expect("append");
            }
            journal.sync().expect("sync");
        } // drop：文件句柄关闭

        let reopened = Journal::open(&path, SyncPolicy::OnFlush).unwrap();
        let recovered = reopened.recovery_scan().expect("recovery_scan");

        prop_assert_eq!(recovered.len(), payloads.len(),
            "帧数不一致: 恢复 {} 帧 vs 写入 {} 帧", recovered.len(), payloads.len());
        for (i, (got, expect)) in recovered.iter().zip(payloads.iter()).enumerate() {
            prop_assert_eq!(&got.0, expect, "第 {} 帧 payload 不一致", i);
        }
    }

    /// 属性 3：WriteThrough（每写 fsync）— 逐条 append 后直接 drop 重开，重放完整
    #[test]
    fn prop_journal_replay_writethrough(payloads in arb_payloads()) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("replay_wt.journal");

        {
            let journal = Journal::open(&path, SyncPolicy::WriteThrough).unwrap();
            for p in &payloads {
                journal.append(p).expect("append (writethrough)");
            }
            // 不显式 sync——WriteThrough 每写已 fsync，drop 后必须可完整重放
        }

        let reopened = Journal::open(&path, SyncPolicy::OnFlush).unwrap();
        let recovered = reopened.recovery_scan().expect("recovery_scan");

        prop_assert_eq!(recovered.len(), payloads.len());
        for (i, (got, expect)) in recovered.iter().zip(payloads.iter()).enumerate() {
            prop_assert_eq!(&got.0, expect, "writethrough 第 {} 帧不一致", i);
        }
    }
}
