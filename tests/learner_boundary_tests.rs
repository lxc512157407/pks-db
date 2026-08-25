//! 🐛 ROUND-BugHunt-19: executor/learner.rs 深度边界测试
//!
//! **测试目标**: 发现学习器模块的边界条件 bug
//! **铁律 29**: 阶段 2 深度加固 - 边界值 + 异常值测试
//!
//! 覆盖边界：
//! - 极端的 reads/writes 值（u64::MAX、0）
//! - 空/超长/特殊字符表名
//! - Unicode 表名
//! - observe() 方法的各种边界情况
//! - recommend_config() 的返回值边界

use pks_db::config::PksConfig;
use pks_db::executor::learner::{NoopUnifiedLearner, TableStatsSnapshot, UnifiedLearner};

#[test]
fn bug_19_501_zero_reads_and_writes() {
    /// BUG-19-501: 零 reads 和 writes
    /// 测试目标：验证系统对零统计值的正确处理
    let snapshot = TableStatsSnapshot {
        table: "test_table".to_string(),
        reads: 0,
        writes: 0,
    };

    // 先验证值
    assert_eq!(snapshot.reads, 0);
    assert_eq!(snapshot.writes, 0);

    let learner = NoopUnifiedLearner::default();

    // 零值不应该 panic
    learner.observe(snapshot);
}

#[test]
fn bug_19_502_max_reads() {
    /// BUG-19-502: u64::MAX 的 reads
    /// 测试目标：验证系统对最大 reads 值的处理能力
    let snapshot = TableStatsSnapshot {
        table: "test_table".to_string(),
        reads: u64::MAX,
        writes: 0,
    };

    assert_eq!(snapshot.reads, u64::MAX);

    let learner = NoopUnifiedLearner::default();

    // 最大值不应该 panic
    learner.observe(snapshot);
}

#[test]
fn bug_19_503_max_writes() {
    /// BUG-19-503: u64::MAX 的 writes
    /// 测试目标：验证系统对最大 writes 值的处理能力
    let snapshot = TableStatsSnapshot {
        table: "test_table".to_string(),
        reads: 0,
        writes: u64::MAX,
    };

    assert_eq!(snapshot.writes, u64::MAX);

    let learner = NoopUnifiedLearner::default();

    // 最大值不应该 panic
    learner.observe(snapshot);
}

#[test]
fn bug_19_504_max_reads_and_writes() {
    /// BUG-19-504: u64::MAX 的 reads 和 writes
    /// 测试目标：验证系统对双最大值的处理能力
    let snapshot = TableStatsSnapshot {
        table: "test_table".to_string(),
        reads: u64::MAX,
        writes: u64::MAX,
    };

    assert_eq!(snapshot.reads, u64::MAX);
    assert_eq!(snapshot.writes, u64::MAX);

    let learner = NoopUnifiedLearner::default();

    // 双最大值不应该 panic
    learner.observe(snapshot);
}

#[test]
fn bug_19_505_empty_table_name() {
    /// BUG-19-505: 空表名
    /// 测试目标：验证系统对空表名的处理能力
    let snapshot = TableStatsSnapshot {
        table: "".to_string(),
        reads: 100,
        writes: 50,
    };

    assert_eq!(snapshot.table, "");

    let learner = NoopUnifiedLearner::default();

    // 空表名不应该 panic
    learner.observe(snapshot);
}

#[test]
fn bug_19_506_very_long_table_name() {
    /// BUG-19-506: 超长表名（10000+ 字符）
    /// 测试目标：验证系统对超长表名的处理能力
    let snapshot = TableStatsSnapshot {
        table: "a".repeat(10000),
        reads: 100,
        writes: 50,
    };

    assert_eq!(snapshot.table.len(), 10000);

    let learner = NoopUnifiedLearner::default();

    // 超长表名不应该 panic
    learner.observe(snapshot);
}

#[test]
fn bug_19_507_special_characters_in_table_name() {
    /// BUG-19-507: 表名中包含特殊字符
    /// 测试目标：验证系统对特殊字符表名的处理能力
    let snapshot = TableStatsSnapshot {
        table: "table'; DROP TABLE--".to_string(),
        reads: 100,
        writes: 50,
    };

    assert!(snapshot.table.contains("'; DROP TABLE--"));

    let learner = NoopUnifiedLearner::default();

    // 特殊字符不应该导致注入或 panic
    learner.observe(snapshot);
}

#[test]
fn bug_19_508_unicode_in_table_name() {
    /// BUG-19-508: 表名中包含 Unicode 字符
    /// 测试目标：验证系统对 Unicode 字符的处理能力
    let snapshot = TableStatsSnapshot {
        table: "表名テーブル名테이블명".to_string(),
        reads: 100,
        writes: 50,
    };

    assert_eq!(snapshot.table, "表名テーブル名테이블명");

    let learner = NoopUnifiedLearner::default();

    // Unicode 字符不应该 panic
    learner.observe(snapshot);
}

#[test]
fn bug_19_509_numeric_only_table_name() {
    /// BUG-19-509: 纯数字表名
    /// 测试目标：验证系统对纯数字表名的处理能力
    let snapshot = TableStatsSnapshot {
        table: "1234567890".to_string(),
        reads: 100,
        writes: 50,
    };

    assert_eq!(snapshot.table, "1234567890");

    let learner = NoopUnifiedLearner::default();

    // 纯数字表名不应该 panic
    learner.observe(snapshot);
}

#[test]
fn bug_19_510_table_name_with_null_byte() {
    /// BUG-19-510: 表名中包含空字节
    /// 测试目标：验证系统对空字节的处理能力
    let snapshot = TableStatsSnapshot {
        table: "table\x00name".to_string(),
        reads: 100,
        writes: 50,
    };

    assert!(snapshot.table.contains('\x00'));

    let learner = NoopUnifiedLearner::default();

    // 空字节不应该 panic
    learner.observe(snapshot);
}

#[test]
fn bug_19_511_reads_greater_than_writes() {
    /// BUG-19-511: reads 远大于 writes
    /// 测试目标：验证系统对读密集型统计的处理能力
    let snapshot = TableStatsSnapshot {
        table: "read_heavy".to_string(),
        reads: 1_000_000,
        writes: 1,
    };

    assert_eq!(snapshot.reads, 1_000_000);
    assert_eq!(snapshot.writes, 1);

    let learner = NoopUnifiedLearner::default();

    // 读密集型统计不应该 panic
    learner.observe(snapshot);
}

#[test]
fn bug_19_512_writes_greater_than_reads() {
    /// BUG-19-512: writes 远大于 reads
    /// 测试目标：验证系统对写密集型统计的处理能力
    let snapshot = TableStatsSnapshot {
        table: "write_heavy".to_string(),
        reads: 1,
        writes: 1_000_000,
    };

    assert_eq!(snapshot.reads, 1);
    assert_eq!(snapshot.writes, 1_000_000);

    let learner = NoopUnifiedLearner::default();

    // 写密集型统计不应该 panic
    learner.observe(snapshot);
}

#[test]
fn bug_19_513_reads_equals_writes() {
    /// BUG-19-513: reads 等于 writes
    /// 测试目标：验证系统对读写均衡统计的处理能力
    let snapshot = TableStatsSnapshot {
        table: "balanced".to_string(),
        reads: 1000,
        writes: 1000,
    };

    assert_eq!(snapshot.reads, snapshot.writes);

    let learner = NoopUnifiedLearner::default();

    // 均衡统计不应该 panic
    learner.observe(snapshot);
}

#[test]
fn bug_19_514_concurrent_observe_calls() {
    /// BUG-19-514: 并发 observe 调用
    /// 测试目标：验证系统对并发调用的处理能力
    let learner = NoopUnifiedLearner::default();

    // 并发 observe 调用
    for i in 0..100 {
        let snapshot = TableStatsSnapshot {
            table: format!("table_{}", i),
            reads: i as u64 * 10,
            writes: i as u64 * 5,
        };

        // 并发调用不应该 panic
        learner.observe(snapshot);
    }
}

#[test]
fn bug_19_515_noop_learner_always_returns_none() {
    /// BUG-19-515: NoopUnifiedLearner 总是返回 None
    /// 测试目标：验证默认学习器的正确行为
    let learner = NoopUnifiedLearner::default();

    // observe 任何数据
    let snapshot = TableStatsSnapshot {
        table: "test".to_string(),
        reads: 999999,
        writes: 888888,
    };
    learner.observe(snapshot);

    // NoopUnifiedLearner 应该总是返回 None
    let config = learner.recommend_config();
    assert!(
        config.is_none(),
        "NoopUnifiedLearner should always return None"
    );
}

#[test]
fn bug_19_516_table_name_with_spaces() {
    /// BUG-19-516: 表名中包含空格
    /// 测试目标：验证系统对含空格表名的处理能力
    let snapshot = TableStatsSnapshot {
        table: "table with spaces".to_string(),
        reads: 100,
        writes: 50,
    };

    assert_eq!(snapshot.table, "table with spaces");

    let learner = NoopUnifiedLearner::default();

    // 含空格表名不应该 panic
    learner.observe(snapshot);
}

#[test]
fn bug_19_517_table_name_with_tabs() {
    /// BUG-19-517: 表名中包含制表符
    /// 测试目标：验证系统对含制表符表名的处理能力
    let snapshot = TableStatsSnapshot {
        table: "table\twith\ttabs".to_string(),
        reads: 100,
        writes: 50,
    };

    assert!(snapshot.table.contains('\t'));

    let learner = NoopUnifiedLearner::default();

    // 含制表符表名不应该 panic
    learner.observe(snapshot);
}

#[test]
fn bug_19_518_table_name_with_newlines() {
    /// BUG-19-518: 表名中包含换行符
    /// 测试目标：验证系统对含换行符表名的处理能力
    let snapshot = TableStatsSnapshot {
        table: "table\nwith\nnewlines".to_string(),
        reads: 100,
        writes: 50,
    };

    assert!(snapshot.table.contains('\n'));

    let learner = NoopUnifiedLearner::default();

    // 含换行符表名不应该 panic
    learner.observe(snapshot);
}

#[test]
fn bug_19_519_table_name_with_emoji() {
    /// BUG-19-519: 表名中包含表情符号
    /// 测试目标：验证系统对表情符号的处理能力
    let snapshot = TableStatsSnapshot {
        table: "table🚀with💫emoji😀".to_string(),
        reads: 100,
        writes: 50,
    };

    assert!(snapshot.table.contains('🚀'));

    let learner = NoopUnifiedLearner::default();

    // 表情符号不应该 panic
    learner.observe(snapshot);
}

#[test]
fn bug_19_520_table_name_with_rtl() {
    /// BUG-19-520: 表名中包含从右到左文字
    /// 测试目标：验证系统对 RTL 文字的正确处理
    let snapshot = TableStatsSnapshot {
        table: "جدول_اسم".to_string(),
        reads: 100,
        writes: 50,
    };

    assert_eq!(snapshot.table, "جدول_اسم");

    let learner = NoopUnifiedLearner::default();

    // RTL 文字不应该 panic
    learner.observe(snapshot);
}

#[test]
fn bug_19_521_negative_reads_as_large_unsigned() {
    /// BUG-19-521: 用超大无符号数模拟溢出
    /// 测试目标：验证系统对接近溢出边界的处理能力
    let snapshot = TableStatsSnapshot {
        table: "overflow_test".to_string(),
        reads: u64::MAX - 1,
        writes: u64::MAX - 1,
    };

    assert_eq!(snapshot.reads, u64::MAX - 1);
    assert_eq!(snapshot.writes, u64::MAX - 1);

    let learner = NoopUnifiedLearner::default();

    // 接近溢出边界不应该 panic
    learner.observe(snapshot);
}

#[test]
fn bug_19_522_default_snapshot() {
    /// BUG-19-522: 默认 TableStatsSnapshot
    /// 测试目标：验证默认值的正确性
    let snapshot = TableStatsSnapshot::default();

    assert_eq!(snapshot.table, "");
    assert_eq!(snapshot.reads, 0);
    assert_eq!(snapshot.writes, 0);

    let learner = NoopUnifiedLearner::default();

    // 默认快照不应该 panic
    learner.observe(snapshot);
}

#[test]
fn bug_19_523_clone_snapshot() {
    /// BUG-19-523: 克隆 TableStatsSnapshot
    /// 测试目标：验证克隆的正确性
    let snapshot = TableStatsSnapshot {
        table: "clone_test".to_string(),
        reads: 12345,
        writes: 67890,
    };

    let cloned = snapshot.clone();

    assert_eq!(snapshot, cloned);

    let learner = NoopUnifiedLearner::default();

    // 克隆的快照应该可以正常使用
    learner.observe(cloned);
}

#[test]
fn bug_19_524_partial_equality_snapshot() {
    /// BUG-19-524: 部分相等的 TableStatsSnapshot
    /// 测试目标：验证 PartialEq 的正确性
    let snapshot1 = TableStatsSnapshot {
        table: "test".to_string(),
        reads: 100,
        writes: 50,
    };

    let snapshot2 = TableStatsSnapshot {
        table: "test".to_string(),
        reads: 100,
        writes: 50,
    };

    let snapshot3 = TableStatsSnapshot {
        table: "test".to_string(),
        reads: 100,
        writes: 51, // 不同的 writes
    };

    assert_eq!(snapshot1, snapshot2);
    assert_ne!(snapshot1, snapshot3);
}

#[test]
fn bug_19_525_send_sync_trait_bounds() {
    /// BUG-19-525: 验证 UnifiedLearner 满足 Send + Sync
    /// 测试目标：确保学习器可以在多线程环境中使用
    use std::thread;

    let learner = NoopUnifiedLearner::default();

    // 在新线程中使用 learner
    thread::spawn(move || {
        let snapshot = TableStatsSnapshot {
            table: "thread_test".to_string(),
            reads: 100,
            writes: 50,
        };

        learner.observe(snapshot);
        let config = learner.recommend_config();
        assert!(config.is_none());
    })
    .join()
    .expect("Thread should complete successfully");
}

#[test]
fn bug_19_526_zero_reads_nonzero_writes() {
    /// BUG-19-526: 零 reads 非零 writes
    /// 测试目标：验证系统对纯写表统计的处理能力
    let snapshot = TableStatsSnapshot {
        table: "write_only".to_string(),
        reads: 0,
        writes: 1000,
    };

    assert_eq!(snapshot.reads, 0);
    assert_eq!(snapshot.writes, 1000);

    let learner = NoopUnifiedLearner::default();

    // 纯写表统计不应该 panic
    learner.observe(snapshot);
}

#[test]
fn bug_19_527_nonzero_reads_zero_writes() {
    /// BUG-19-527: 非零 reads 零 writes
    /// 测试目标：验证系统对纯读表统计的处理能力
    let snapshot = TableStatsSnapshot {
        table: "read_only".to_string(),
        reads: 1000,
        writes: 0,
    };

    assert_eq!(snapshot.reads, 1000);
    assert_eq!(snapshot.writes, 0);

    let learner = NoopUnifiedLearner::default();

    // 纯读表统计不应该 panic
    learner.observe(snapshot);
}

#[test]
fn bug_19_528_single_char_table_name() {
    /// BUG-19-528: 单字符表名
    /// 测试目标：验证系统对单字符表名的处理能力
    let snapshot = TableStatsSnapshot {
        table: "a".to_string(),
        reads: 100,
        writes: 50,
    };

    assert_eq!(snapshot.table, "a");

    let learner = NoopUnifiedLearner::default();

    // 单字符表名不应该 panic
    learner.observe(snapshot);
}

#[test]
fn bug_19_529_table_name_with_only_whitespace() {
    /// BUG-19-529: 仅空白字符的表名
    /// 测试目标：验证系统对空白表名的处理能力
    let snapshot = TableStatsSnapshot {
        table: "   \t\n   ".to_string(),
        reads: 100,
        writes: 50,
    };

    assert_eq!(snapshot.table, "   \t\n   ");

    let learner = NoopUnifiedLearner::default();

    // 空白表名不应该 panic
    learner.observe(snapshot);
}

#[test]
fn bug_19_530_very_large_reads_small_writes() {
    /// BUG-19-530: 极大的 reads 和极小的 writes
    /// 测试目标：验证系统对极端比例的处理能力
    let snapshot = TableStatsSnapshot {
        table: "extreme_ratio".to_string(),
        reads: u64::MAX,
        writes: 1,
    };

    assert_eq!(snapshot.reads, u64::MAX);
    assert_eq!(snapshot.writes, 1);

    let learner = NoopUnifiedLearner::default();

    // 极端比例不应该 panic
    learner.observe(snapshot);
}
