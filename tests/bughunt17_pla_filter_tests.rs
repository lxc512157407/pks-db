#![allow(clippy::cognitive_complexity)]
//! ROUND-BugHunt-17：learned_index_pla + filter_optimizer + wal 边界/异常 bug 猎杀

use pks_db::storage::columnar_store::ColumnValue;
use pks_db::storage::filter_optimizer::{
    FilterCondition, FilterGroup, FilterOptimizer, TableFilterContext,
};
use pks_db::storage::learned_index_pla::PiecewiseLinearIndex;
use pks_db::storage::wal::group_commit::GroupCommitWal;
use pks_db::storage::wal::types::{TxnId, WalConfig, WalEntry, WalLsn, WalOpType};
use pks_db::storage::zone_map::ZoneMap;

// ──────────────────────────────────────────────
// 1. PiecewiseLinearIndex 边界
// ──────────────────────────────────────────────

#[test]
fn pla_empty_predict() {
    let idx = PiecewiseLinearIndex::new(8);
    let (pos, err) = idx.predict(42.0);
    assert_eq!(pos, 0);
    assert_eq!(err, 0);
    assert_eq!(idx.segment_count(), 0);
}

#[test]
fn pla_train_single_point() {
    let mut idx = PiecewiseLinearIndex::new(8);
    idx.train(&[10.0], &[0]);
    assert_eq!(idx.segment_count(), 1);
    let (pos, _err) = idx.predict(10.0);
    assert_eq!(pos, 0);
}

#[test]
fn pla_train_two_points() {
    let mut idx = PiecewiseLinearIndex::new(8);
    idx.train(&[10.0, 20.0], &[0, 100]);
    assert!(idx.segment_count() >= 1);
    let (pos, _err) = idx.predict(10.0);
    assert_eq!(pos, 0);
    let (pos2, _err2) = idx.predict(20.0);
    assert_eq!(pos2, 100);
}

#[test]
fn pla_train_empty() {
    let mut idx = PiecewiseLinearIndex::new(8);
    idx.train(&[], &[]);
    assert_eq!(idx.segment_count(), 0);
    assert_eq!(idx.trained_samples(), 0);
}

#[test]
fn pla_predict_outside_range() {
    let mut idx = PiecewiseLinearIndex::new(8);
    idx.train(&[10.0, 20.0], &[0, 100]);
    // 预测超出训练范围的 key：PLA 按最近 segment 的线性模型外推，
    // slope=(100-0)/(20-10)=10/单位，pos(1000)≈0+10*(1000-10)=9900（线性外推，非异常）。
    // 核心不变量：不应 panic；返回有限 u64 位置即可（外推值由调用方结合误差带判断）。
    let (pos, _err) = idx.predict(1000.0);
    assert!(
        pos <= 10_000_000,
        "外推位置应为有限值且不 panic，实际: {}",
        pos
    );
}

#[test]
fn pla_update_and_flush() {
    let mut idx = PiecewiseLinearIndex::new(8);
    idx.train(&[10.0, 20.0], &[0, 100]);
    // update 未达阈值不重建
    idx.update(15.0, 50);
    assert_eq!(idx.pending_update_count(), 1);
    assert_eq!(idx.segment_count(), 1); // 仍是旧模型

    // flush 后重建
    idx.flush_pending_updates();
    assert_eq!(idx.pending_update_count(), 0);
    assert!(idx.segment_count() >= 1);
}

#[test]
fn pla_update_reaches_threshold() {
    let mut idx = PiecewiseLinearIndex::new(8);
    idx.train(&[10.0, 20.0], &[0, 100]);
    // 大量 update 触发自动重建（DEFAULT_REBUILD_THRESHOLD=64）：
    // pending 达到 64 即重建并清空，故 100 次 update 后 pending = 100 - 64 = 36（< 阈值）。
    // 核心不变量：触发了至少一次自动重建 → pending 必小于阈值 64，且模型仍可用。
    for i in 0..100 {
        idx.update(i as f64, i as u64 * 10);
    }
    assert!(
        idx.pending_update_count() < 64,
        "100 次 update 应已触发自动重建（阈值 64），pending 应 < 64，实际: {}",
        idx.pending_update_count()
    );
    assert!(idx.segment_count() >= 1);
}

#[test]
fn pla_clone_is_independent() {
    let mut idx = PiecewiseLinearIndex::new(8);
    idx.train(&[10.0, 20.0], &[0, 100]);
    let mut clone = idx.clone();
    clone.update(15.0, 50);
    // 原始不受影响
    assert_eq!(idx.pending_update_count(), 0);
    assert_eq!(clone.pending_update_count(), 1);
}

// ──────────────────────────────────────────────
// 2. FilterOptimizer 边界
// ──────────────────────────────────────────────

#[test]
fn filter_empty_conditions() {
    let mut opt = FilterOptimizer::new();
    let ctx = TableFilterContext::new(5);
    let group = FilterGroup::new();
    let (candidates, stats) = opt.filter(&group, &ctx);
    assert_eq!(candidates.len(), 5);
    assert_eq!(stats.final_candidates, 5);
}

#[test]
fn filter_zero_blocks() {
    let mut opt = FilterOptimizer::new();
    let ctx = TableFilterContext::new(0);
    let group = FilterGroup::eq("x", ColumnValue::I64(1));
    let (candidates, _stats) = opt.filter(&group, &ctx);
    assert!(candidates.is_empty());
}

#[test]
fn filter_full_scan_no_meta() {
    let mut opt = FilterOptimizer::new();
    let ctx = TableFilterContext::new(3);
    let group = FilterGroup::eq("x", ColumnValue::I64(1));
    let (candidates, stats) = opt.filter(&group, &ctx);
    // 无 ZoneMap/Bloom/Aeris → FullScan → 全部块
    assert_eq!(candidates.len(), 3);
    assert_eq!(stats.final_candidates, 3);
}

#[test]
fn filter_with_zone_map_eq() {
    let mut opt = FilterOptimizer::new();
    let mut ctx = TableFilterContext::new(3);
    ctx.set_block_zone_map(
        0,
        "x",
        ZoneMap {
            min: ColumnValue::I64(1),
            max: ColumnValue::I64(10),
            null_count: 0,
            distinct_count: 5,
        },
    );
    ctx.set_block_zone_map(
        1,
        "x",
        ZoneMap {
            min: ColumnValue::I64(20),
            max: ColumnValue::I64(30),
            null_count: 0,
            distinct_count: 5,
        },
    );
    ctx.set_block_zone_map(
        2,
        "x",
        ZoneMap {
            min: ColumnValue::I64(5),
            max: ColumnValue::I64(15),
            null_count: 0,
            distinct_count: 5,
        },
    );
    let group = FilterGroup::eq("x", ColumnValue::I64(7));
    let (candidates, _stats) = opt.filter(&group, &ctx);
    // 块 1 (max=30, min=20) 不包含 7 → 被剪枝
    assert!(!candidates.contains(&1));
    // 块 0 和 2 可能包含 7
    assert!(candidates.contains(&0));
    assert!(candidates.contains(&2));
}

#[test]
fn filter_with_zone_map_range() {
    let mut opt = FilterOptimizer::new();
    let mut ctx = TableFilterContext::new(3);
    ctx.set_block_zone_map(
        0,
        "x",
        ZoneMap {
            min: ColumnValue::I64(1),
            max: ColumnValue::I64(10),
            null_count: 0,
            distinct_count: 5,
        },
    );
    ctx.set_block_zone_map(
        1,
        "x",
        ZoneMap {
            min: ColumnValue::I64(20),
            max: ColumnValue::I64(30),
            null_count: 0,
            distinct_count: 5,
        },
    );
    let group = FilterGroup::new().and(FilterCondition::Gte {
        field: "x".to_string(),
        value: ColumnValue::I64(15),
    });
    let (candidates, _stats) = opt.filter(&group, &ctx);
    // 块 0 (max=10 < 15) → 被剪枝
    assert!(!candidates.contains(&0));
    // 块 1 (max=30 >= 15) → 保留
    assert!(candidates.contains(&1));
}

#[test]
fn filter_reset_stats() {
    let mut opt = FilterOptimizer::new();
    let ctx = TableFilterContext::new(2);
    let group = FilterGroup::eq("x", ColumnValue::I64(1));
    opt.filter(&group, &ctx);
    assert!(opt.stats().queries_processed > 0);
    opt.reset_stats();
    assert_eq!(opt.stats().queries_processed, 0);
}

#[test]
fn filter_stats_pruning_rate() {
    let stats = pks_db::storage::filter_optimizer::FilterStats {
        total_blocks: 100,
        final_candidates: 30,
        ..Default::default()
    };
    assert!((stats.pruning_rate() - 0.7).abs() < 0.001);
}

// ──────────────────────────────────────────────
// 3. WAL GroupCommit 边界
// ──────────────────────────────────────────────

fn make_wal_entry(lsn: u64, data: Vec<u8>) -> WalEntry {
    WalEntry::new(
        WalLsn::new(lsn),
        TxnId::new(0),
        WalLsn::new(0),
        WalOpType::Insert,
        "test".to_string(),
        0,
        data,
    )
}

#[test]
fn wal_write_and_close() {
    let tmp = std::env::temp_dir().join(format!(
        "pks_wal_test_{}.wal",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let config = WalConfig::new(&tmp);
    let wal = GroupCommitWal::new(config).expect("WAL 创建应成功");
    let entry = make_wal_entry(0, b"hello".to_vec());
    let lsn = wal.write(entry).expect("WAL 写入应成功");
    assert!(lsn > 0);
    drop(wal); // Drop 应正常关闭
    let _ = std::fs::remove_file(&tmp);
}

#[test]
fn wal_write_async() {
    let tmp = std::env::temp_dir().join(format!(
        "pks_wal_async_{}.wal",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let config = WalConfig::new(&tmp);
    let wal = GroupCommitWal::new(config).expect("WAL 创建应成功");
    let entry = make_wal_entry(0, b"async".to_vec());
    let lsn = wal.write_async(entry).expect("WAL 异步写入应成功");
    assert!(lsn > 0);
    drop(wal);
    let _ = std::fs::remove_file(&tmp);
}

#[test]
fn wal_current_lsn_increments() {
    let tmp = std::env::temp_dir().join(format!(
        "pks_wal_lsn_{}.wal",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let config = WalConfig::new(&tmp);
    let wal = GroupCommitWal::new(config).expect("WAL 创建应成功");
    let lsn0 = wal.current_lsn();
    let _ = wal.write(make_wal_entry(0, b"a".to_vec())).unwrap();
    let lsn1 = wal.current_lsn();
    assert!(lsn1 > lsn0);
    drop(wal);
    let _ = std::fs::remove_file(&tmp);
}

#[test]
fn wal_multiple_writes() {
    let tmp = std::env::temp_dir().join(format!(
        "pks_wal_multi_{}.wal",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let config = WalConfig::new(&tmp);
    let wal = GroupCommitWal::new(config).expect("WAL 创建应成功");
    for i in 0..10 {
        let _ = wal
            .write(make_wal_entry(0, format!("data_{}", i).into_bytes()))
            .unwrap();
    }
    assert!(wal.current_lsn() >= 11);
    drop(wal);
    let _ = std::fs::remove_file(&tmp);
}

#[test]
fn wal_op_type_from_u8() {
    // ARIES 完整枚举：Begin=0, Insert=1, Update=2, Delete=3, Commit=4, Checkpoint=5, CLR=6, Abort=7
    assert_eq!(WalOpType::from_u8(0), Some(WalOpType::Begin));
    assert_eq!(WalOpType::from_u8(1), Some(WalOpType::Insert));
    assert_eq!(WalOpType::from_u8(2), Some(WalOpType::Update));
    assert_eq!(WalOpType::from_u8(3), Some(WalOpType::Delete));
    assert_eq!(WalOpType::from_u8(4), Some(WalOpType::Commit));
    assert_eq!(WalOpType::from_u8(5), Some(WalOpType::Checkpoint));
    assert_eq!(WalOpType::from_u8(6), Some(WalOpType::CLR));
    assert_eq!(WalOpType::from_u8(7), Some(WalOpType::Abort));
    assert_eq!(WalOpType::from_u8(8), None);
    assert_eq!(WalOpType::from_u8(255), None);
}
