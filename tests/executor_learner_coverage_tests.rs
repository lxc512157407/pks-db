//! executor::learner 覆盖率加固测试
//!
//! 覆盖 src/executor/learner.rs：
//! - TableStatsSnapshot（Default / PartialEq / Clone）
//! - NoopUnifiedLearner（observe 空操作 / recommend_config 返回 None）
//! - UnifiedLearner trait（经 trait 对象 + 自定义实现调用）
//!
//! 经 pub 路径 `pks_db::executor::learner::*`。

use std::sync::Mutex;

use pks_db::executor::learner::{
    NoopUnifiedLearner, TableStatsSnapshot, UnifiedLearner,
};

#[test]
fn table_stats_snapshot_default() {
    let s = TableStatsSnapshot::default();
    assert_eq!(s.table, "");
    assert_eq!(s.reads, 0);
    assert_eq!(s.writes, 0);
}

#[test]
fn table_stats_snapshot_eq_and_clone() {
    let a = TableStatsSnapshot {
        table: "orders".into(),
        reads: 10,
        writes: 3,
    };
    let b = a.clone();
    assert_eq!(a, b);

    let mut c = a.clone();
    c.reads = 11;
    assert_ne!(a, c);
}

#[test]
fn noop_learner_observe_is_noop() {
    let learner = NoopUnifiedLearner;
    // observe 不应 panic，也不产生任何可观测副作用
    learner.observe(TableStatsSnapshot {
        table: "t".into(),
        reads: 100,
        writes: 50,
    });
}

#[test]
fn noop_learner_recommend_returns_none() {
    let learner = NoopUnifiedLearner;
    assert!(learner.recommend_config().is_none());
}

#[test]
fn noop_learner_default_constructs() {
    let _l = NoopUnifiedLearner::default();
}

#[test]
fn unified_learner_trait_object_dispatch() {
    // 经 trait 对象调用，覆盖 vtable 分发路径
    let learner: &dyn UnifiedLearner = &NoopUnifiedLearner;
    learner.observe(TableStatsSnapshot::default());
    assert!(learner.recommend_config().is_none());
}

/// 记录型学习器：累计 observe 调用次数，达到阈值后给出（空）建议。
/// 用于验证 trait 可被外部实现并驱动 observe / recommend_config。
struct CountingLearner {
    observations: Mutex<u64>,
    threshold: u64,
}

impl CountingLearner {
    fn new(threshold: u64) -> Self {
        Self {
            observations: Mutex::new(0),
            threshold,
        }
    }
}

impl UnifiedLearner for CountingLearner {
    fn observe(&self, _stats: TableStatsSnapshot) {
        let mut n = self.observations.lock().unwrap();
        *n += 1;
    }

    fn recommend_config(&self) -> Option<pks_db::config::PksConfig> {
        let n = *self.observations.lock().unwrap();
        if n >= self.threshold {
            Some(pks_db::config::PksConfig::default())
        } else {
            None
        }
    }
}

#[test]
fn custom_learner_trait_impl_observes_and_recommends() {
    let learner = CountingLearner::new(3);
    assert!(learner.recommend_config().is_none());

    learner.observe(TableStatsSnapshot {
        table: "a".into(),
        reads: 1,
        writes: 0,
    });
    learner.observe(TableStatsSnapshot {
        table: "b".into(),
        reads: 0,
        writes: 1,
    });
    assert!(learner.recommend_config().is_none()); // 2 < 3

    learner.observe(TableStatsSnapshot {
        table: "c".into(),
        reads: 5,
        writes: 5,
    });
    assert!(learner.recommend_config().is_some()); // 3 >= 3
}

#[test]
fn unified_learner_is_send_sync_object_safe() {
    // UnifiedLearner: Send + Sync —— 确认可在多线程上下文以 trait 对象持有
    fn assert_send_sync<T: UnifiedLearner>(_: &T) {}
    let learner = NoopUnifiedLearner;
    assert_send_sync(&learner);

    // 跨线程移动 trait 对象
    let boxed: Box<dyn UnifiedLearner> = Box::new(NoopUnifiedLearner);
    let h = std::thread::spawn(move || {
        boxed.observe(TableStatsSnapshot::default());
        boxed.recommend_config().is_none()
    });
    assert!(h.join().unwrap());
}
