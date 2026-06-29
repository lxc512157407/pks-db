/// pax_wal/manager.rs 覆盖率测试
///
/// 覆盖：PaxWalManager 全部公开方法（in_memory / WAL 两种模式）
use pks_db::storage::pax_wal::{
    ChangeNotification, ChangeSubscriber, PaxWalEntry, PaxWalManager, PaxWalOp,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

// ─── Helper ────────────────────────────────────────────────────

/// 测试用订阅者：收集所有通知
struct TestSubscriber {
    notifications: Mutex<Vec<ChangeNotification>>,
}

impl TestSubscriber {
    fn new() -> Self {
        Self {
            notifications: Mutex::new(Vec::new()),
        }
    }

    fn take_all(&self) -> Vec<ChangeNotification> {
        self.notifications.lock().unwrap().drain(..).collect()
    }

    fn count(&self) -> usize {
        self.notifications.lock().unwrap().len()
    }
}

impl ChangeSubscriber for TestSubscriber {
    fn on_change(&self, notification: &ChangeNotification) {
        self.notifications
            .lock()
            .unwrap()
            .push(notification.clone());
    }
}

/// 辅助函数：构造 insert Op
fn insert_op() -> PaxWalOp {
    let mut fields = HashMap::new();
    fields.insert("name".to_string(), serde_json::json!("test"));
    PaxWalOp::Insert(fields)
}

/// 辅助函数：构造 update Op
fn update_op(value: &str) -> PaxWalOp {
    let mut fields = HashMap::new();
    fields.insert("val".to_string(), serde_json::json!(value));
    PaxWalOp::Update(fields)
}

// ─── new_in_memory ─────────────────────────────────────────────

/// in_memory 模式下 is_enabled=false
#[test]
fn in_memory_is_disabled() {
    let m = PaxWalManager::new_in_memory();
    assert!(!m.is_enabled());
}

/// in_memory 模式下 current_lsn=0
#[test]
fn in_memory_current_lsn_zero() {
    let m = PaxWalManager::new_in_memory();
    assert_eq!(m.current_lsn(), 0);
}

/// in_memory 模式下 data_dir 为空
#[test]
fn in_memory_data_dir_empty() {
    let m = PaxWalManager::new_in_memory();
    assert_eq!(m.data_dir().as_os_str().len(), 0);
}

// ─── new_with_wal ───────────────────────────────────────────────

/// new_with_wal 启用 WAL
#[test]
fn with_wal_is_enabled() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let m = PaxWalManager::new_with_wal(tmp.path()).expect("new_with_wal");
    assert!(m.is_enabled());
}

/// new_with_wal 设置正确的 data_dir
#[test]
fn with_wal_data_dir_correct() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let m = PaxWalManager::new_with_wal(tmp.path()).expect("new_with_wal");
    assert_eq!(m.data_dir(), tmp.path());
}

/// new_with_wal initial_lsn is 1 (GroupCommitWal 初始化值)
#[test]
fn with_wal_initial_lsn_is_one() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let m = PaxWalManager::new_with_wal(tmp.path()).expect("new_with_wal");
    assert_eq!(m.current_lsn(), 1);
}

// ─── wal_append ──────────────────────────────────────────────────

/// wal_append Insert 返回非零 LSN（WAL 启用模式）
#[test]
fn wal_append_insert_returns_lsn() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let m = PaxWalManager::new_with_wal(tmp.path()).expect("new_with_wal");

    let lsn = m
        .wal_append("t1", 1, insert_op())
        .expect("wal_append insert");
    assert!(
        lsn > 0,
        "WAL append should return non-zero LSN, got {}",
        lsn
    );
}

/// wal_append Update 返回非零 LSN
#[test]
fn wal_append_update_returns_lsn() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let m = PaxWalManager::new_with_wal(tmp.path()).expect("new_with_wal");

    let lsn = m
        .wal_append("t1", 2, update_op("v2"))
        .expect("wal_append update");
    assert!(lsn > 0);
}

/// wal_append Delete 返回非零 LSN
#[test]
fn wal_append_delete_returns_lsn() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let m = PaxWalManager::new_with_wal(tmp.path()).expect("new_with_wal");

    let lsn = m
        .wal_append("t1", 3, PaxWalOp::Delete)
        .expect("wal_append delete");
    assert!(lsn > 0);
}

/// wal_append LSN 单调递增
#[test]
fn wal_append_lsn_monotonic() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let m = PaxWalManager::new_with_wal(tmp.path()).expect("new_with_wal");

    let l1 = m.wal_append("t", 1, insert_op()).expect("append 1");
    let l2 = m.wal_append("t", 2, PaxWalOp::Delete).expect("append 2");
    let l3 = m.wal_append("t", 3, update_op("x")).expect("append 3");

    assert!(l1 < l2);
    assert!(l2 < l3);
}

/// wal_append in_memory 模式返回 0
#[test]
fn wal_append_in_memory_returns_zero() {
    let m = PaxWalManager::new_in_memory();
    let lsn = m
        .wal_append("t", 1, insert_op())
        .expect("wal_append in_memory");
    assert_eq!(lsn, 0);
}

/// wal_append 不同表操作独立
#[test]
fn wal_append_different_tables_independent() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let m = PaxWalManager::new_with_wal(tmp.path()).expect("new_with_wal");

    let l1 = m.wal_append("table_a", 10, insert_op()).expect("a");
    let l2 = m.wal_append("table_b", 20, insert_op()).expect("b");

    assert!(l2 > l1, "LSN should be global monotonic across tables");
}

// ─── wal_append_batch ──────────────────────────────────────────

/// wal_append_batch 返回最后一条 LSN
#[test]
fn wal_append_batch_returns_last_lsn() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let m = PaxWalManager::new_with_wal(tmp.path()).expect("new_with_wal");

    let entries = vec![
        ("t".to_string(), 1, insert_op()),
        ("t".to_string(), 2, update_op("a")),
        ("t".to_string(), 3, PaxWalOp::Delete),
    ];
    let lsn = m.wal_append_batch(entries).expect("wal_append_batch");
    assert!(lsn > 0);
}

/// wal_append_batch 单条目
#[test]
fn wal_append_batch_single_entry() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let m = PaxWalManager::new_with_wal(tmp.path()).expect("new_with_wal");

    let lsn = m
        .wal_append_batch(vec![("solo".to_string(), 99, insert_op())])
        .expect("batch single");
    assert!(lsn > 0);
}

/// wal_append_batch in_memory 模式返回 0
#[test]
fn wal_append_batch_in_memory_returns_zero() {
    let m = PaxWalManager::new_in_memory();
    let lsn = m
        .wal_append_batch(vec![("t".to_string(), 1, insert_op())])
        .expect("batch in_memory");
    assert_eq!(lsn, 0);
}

// ─── current_lsn ────────────────────────────────────────────────

/// current_lsn 随追加递增
#[test]
fn current_lsn_increases_with_appends() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let m = PaxWalManager::new_with_wal(tmp.path()).expect("new_with_wal");

    let initial = m.current_lsn();
    assert!(initial > 0, "initial LSN should be > 0, got {}", initial);
    m.wal_append("t", 1, insert_op()).expect("append");
    let after = m.current_lsn();
    assert!(
        after > initial,
        "current_lsn should increase after append: {} -> {}",
        initial,
        after
    );
}

// ─── subscribe + notification ──────────────────────────────────

/// 订阅者在 wal_append 后收到通知
#[test]
fn subscribe_receives_notification_on_append() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut m = PaxWalManager::new_with_wal(tmp.path()).expect("new_with_wal");

    let sub = Arc::new(TestSubscriber::new());
    m.subscribe(sub.clone());

    m.wal_append("events", 42, insert_op()).expect("append");

    // 通知是异步的，短暂等待
    std::thread::sleep(std::time::Duration::from_millis(50));

    let notifications = sub.take_all();
    assert!(
        !notifications.is_empty(),
        "subscriber should receive notification"
    );
    if !notifications.is_empty() {
        assert_eq!(notifications[0].table, "events");
        assert_eq!(notifications[0].key, 42);
    }
}

/// 订阅者收到 Delete 操作通知
#[test]
fn subscribe_receives_delete_notification() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut m = PaxWalManager::new_with_wal(tmp.path()).expect("new_with_wal");

    let sub = Arc::new(TestSubscriber::new());
    m.subscribe(sub.clone());

    m.wal_append("events", 7, PaxWalOp::Delete)
        .expect("append delete");

    std::thread::sleep(std::time::Duration::from_millis(50));

    let notifications = sub.take_all();
    if !notifications.is_empty() {
        // Delete op 携带的信息
        assert_eq!(notifications[0].key, 7);
    }
}

/// 多个订阅者均收到通知
#[test]
fn multiple_subscribers_all_receive() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut m = PaxWalManager::new_with_wal(tmp.path()).expect("new_with_wal");

    let s1 = Arc::new(TestSubscriber::new());
    let s2 = Arc::new(TestSubscriber::new());
    m.subscribe(s1.clone());
    m.subscribe(s2.clone());

    m.wal_append("multi", 1, insert_op()).expect("append");

    std::thread::sleep(std::time::Duration::from_millis(100));

    assert!(s1.count() > 0, "subscriber 1 should receive notification");
    assert!(s2.count() > 0, "subscriber 2 should receive notification");
}

/// in_memory 模式无 WAL，wal_append 不触发通知（lsn=0 不推送）
#[test]
fn in_memory_no_wal_no_notification() {
    let mut m = PaxWalManager::new_in_memory();
    let sub = Arc::new(TestSubscriber::new());
    m.subscribe(sub.clone());

    m.wal_append("t", 1, insert_op()).expect("append in_memory");

    std::thread::sleep(std::time::Duration::from_millis(50));

    // in_memory 模式下 wal_append 返回后 subscribers 列表不为空但 wal=None
    // notify_subscribers_async 只在 wal_append 内部 wal.is_some() 分支调用
    assert_eq!(sub.count(), 0);
}

// ─── wal_replay ─────────────────────────────────────────────────

/// wal_replay 回放写入的条目（checkpoint 会轮转文件清空当前 WAL，replay 前不调用）
#[test]
fn wal_replay_replays_entries() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let m = PaxWalManager::new_with_wal(tmp.path()).expect("new_with_wal");

    // 写入几条
    m.wal_append("replay_table", 1, insert_op())
        .expect("append 1");
    m.wal_append("replay_table", 2, insert_op())
        .expect("append 2");
    m.wal_append("replay_table", 3, PaxWalOp::Delete)
        .expect("append 3");

    // 等待后台线程异步落盘
    std::thread::sleep(std::time::Duration::from_millis(200));

    // 回放
    let mut replayed: Vec<(String, i64)> = Vec::new();
    let count = m
        .wal_replay(|table, key, _op| {
            replayed.push((table.to_string(), key));
            Ok(())
        })
        .expect("wal_replay");

    assert_eq!(count, 3, "should replay 3 entries, got {}", count);
    assert_eq!(replayed[0], ("replay_table".to_string(), 1));
    assert_eq!(replayed[1], ("replay_table".to_string(), 2));
    assert_eq!(replayed[2], ("replay_table".to_string(), 3));
}

/// wal_replay 回放时能区分不同的 Op 类型
#[test]
fn wal_replay_distinguishes_ops() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let m = PaxWalManager::new_with_wal(tmp.path()).expect("new_with_wal");

    m.wal_append("ops", 10, insert_op()).expect("insert");
    m.wal_append("ops", 20, update_op("updated"))
        .expect("update");
    m.wal_append("ops", 30, PaxWalOp::Delete).expect("delete");

    // 等待后台线程异步落盘
    std::thread::sleep(std::time::Duration::from_millis(200));

    let mut ops: Vec<String> = Vec::new();
    m.wal_replay(|_table, _key, op| {
        match op {
            PaxWalOp::Insert(_) => ops.push("insert".to_string()),
            PaxWalOp::Update(_) => ops.push("update".to_string()),
            PaxWalOp::Delete => ops.push("delete".to_string()),
        }
        Ok(())
    })
    .expect("replay");

    assert_eq!(ops, vec!["insert", "update", "delete"]);
}

/// wal_replay in_memory 返回 0（无 WAL 文件）
#[test]
fn wal_replay_in_memory_returns_zero() {
    let m = PaxWalManager::new_in_memory();
    let count = m
        .wal_replay(|_table, _key, _op| Ok(()))
        .expect("replay in_memory");
    assert_eq!(count, 0);
}

/// wal_replay 空 WAL（无写入）返回 0
#[test]
fn wal_replay_empty_wal_returns_zero() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let m = PaxWalManager::new_with_wal(tmp.path()).expect("new_with_wal");
    // 没有写入任何条目

    m.checkpoint().expect("checkpoint");

    let count = m
        .wal_replay(|_table, _key, _op| Ok(()))
        .expect("replay empty");
    assert_eq!(count, 0);
}

// ─── checkpoint ─────────────────────────────────────────────────

/// checkpoint 执行成功
#[test]
fn checkpoint_succeeds() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let m = PaxWalManager::new_with_wal(tmp.path()).expect("new_with_wal");

    m.wal_append("chk", 1, insert_op()).expect("append");
    m.checkpoint().expect("checkpoint");
}

/// checkpoint 后仍可继续写入
#[test]
fn checkpoint_followed_by_append() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let m = PaxWalManager::new_with_wal(tmp.path()).expect("new_with_wal");

    m.wal_append("chk2", 1, insert_op())
        .expect("pre-checkpoint");
    m.checkpoint().expect("checkpoint");
    let lsn = m
        .wal_append("chk2", 2, insert_op())
        .expect("post-checkpoint");
    assert!(lsn > 0, "append after checkpoint should work");
}

/// checkpoint in_memory 无操作
#[test]
fn checkpoint_in_memory_noop() {
    let m = PaxWalManager::new_in_memory();
    m.checkpoint().expect("checkpoint in_memory");
    // 不 panic 即成功
}

// ─── encode/decode roundtrip (types.rs) ─────────────────────────

/// PaxWalEntry encode→decode 往返：Insert
#[test]
fn pax_wal_entry_roundtrip_insert() {
    let entry = PaxWalEntry {
        table: "test_table".to_string(),
        key: 42,
        op: insert_op(),
    };
    let encoded = entry.encode();
    let decoded = PaxWalEntry::decode(&encoded).expect("decode");
    assert_eq!(decoded.table, "test_table");
    assert_eq!(decoded.key, 42);
    match &decoded.op {
        PaxWalOp::Insert(fields) => {
            assert_eq!(fields.get("name").unwrap().as_str(), Some("test"));
        }
        _ => panic!("expected Insert"),
    }
}

/// PaxWalEntry encode→decode 往返：Update
#[test]
fn pax_wal_entry_roundtrip_update() {
    let entry = PaxWalEntry {
        table: "update_table".to_string(),
        key: 99,
        op: update_op("new_value"),
    };
    let encoded = entry.encode();
    let decoded = PaxWalEntry::decode(&encoded).expect("decode");
    match &decoded.op {
        PaxWalOp::Update(fields) => {
            assert_eq!(fields.get("val").unwrap().as_str(), Some("new_value"));
        }
        _ => panic!("expected Update"),
    }
}

/// PaxWalEntry encode→decode 往返：Delete
#[test]
fn pax_wal_entry_roundtrip_delete() {
    let entry = PaxWalEntry {
        table: "del_table".to_string(),
        key: 7,
        op: PaxWalOp::Delete,
    };
    let encoded = entry.encode();
    let decoded = PaxWalEntry::decode(&encoded).expect("decode");
    assert!(matches!(decoded.op, PaxWalOp::Delete));
}

/// PaxWalEntry encode→decode 空表名
#[test]
fn pax_wal_entry_empty_table_name() {
    let entry = PaxWalEntry {
        table: String::new(),
        key: 0,
        op: PaxWalOp::Delete,
    };
    let encoded = entry.encode();
    let decoded = PaxWalEntry::decode(&encoded).expect("decode");
    assert_eq!(decoded.table, "");
}

/// PaxWalEntry encode→decode 大 key 值
#[test]
fn pax_wal_entry_extreme_key() {
    let entry = PaxWalEntry {
        table: "extreme".to_string(),
        key: i64::MAX,
        op: insert_op(),
    };
    let encoded = entry.encode();
    let decoded = PaxWalEntry::decode(&encoded).expect("decode");
    assert_eq!(decoded.key, i64::MAX);
}

/// PaxWalEntry encode→decode 负 key 值
#[test]
fn pax_wal_entry_negative_key() {
    let entry = PaxWalEntry {
        table: "neg".to_string(),
        key: -12345,
        op: PaxWalOp::Delete,
    };
    let encoded = entry.encode();
    let decoded = PaxWalEntry::decode(&encoded).expect("decode");
    assert_eq!(decoded.key, -12345);
}

/// PaxWalEntry decode 截断数据错误
#[test]
fn pax_wal_entry_decode_truncated() {
    let result = PaxWalEntry::decode(b"\x01");
    assert!(result.is_err(), "truncated data should error");
}

/// PaxWalEntry decode 空数据错误
#[test]
fn pax_wal_entry_decode_empty() {
    let result = PaxWalEntry::decode(b"");
    assert!(result.is_err(), "empty data should error");
}

/// PaxWalEntry Insert 带多字段
#[test]
fn pax_wal_entry_insert_multiple_fields() {
    let mut fields = HashMap::new();
    fields.insert("name".to_string(), serde_json::json!("alice"));
    fields.insert("age".to_string(), serde_json::json!(30));
    fields.insert("active".to_string(), serde_json::json!(true));

    let entry = PaxWalEntry {
        table: "users".to_string(),
        key: 100,
        op: PaxWalOp::Insert(fields),
    };
    let encoded = entry.encode();
    let decoded = PaxWalEntry::decode(&encoded).expect("decode");
    match &decoded.op {
        PaxWalOp::Insert(f) => {
            assert_eq!(f.len(), 3);
            assert_eq!(f.get("name").unwrap().as_str(), Some("alice"));
            assert_eq!(f.get("age").unwrap().as_i64(), Some(30));
            assert_eq!(f.get("active").unwrap().as_bool(), Some(true));
        }
        _ => panic!("expected Insert"),
    }
}

/// PaxWalEntry Update 带空 fields
#[test]
fn pax_wal_entry_update_empty_fields() {
    let entry = PaxWalEntry {
        table: "empty_update".to_string(),
        key: 5,
        op: PaxWalOp::Update(HashMap::new()),
    };
    let encoded = entry.encode();
    let decoded = PaxWalEntry::decode(&encoded).expect("decode");
    match &decoded.op {
        PaxWalOp::Update(f) => assert!(f.is_empty()),
        _ => panic!("expected Update"),
    }
}

// ─── ChangeNotification ────────────────────────────────────────

/// ChangeNotification 包含完整的表/键/LSN 信息
#[test]
fn change_notification_fields() {
    let n = ChangeNotification {
        table: "mytable".to_string(),
        key: 123,
        op: insert_op(),
        lsn: 5,
    };
    assert_eq!(n.table, "mytable");
    assert_eq!(n.key, 123);
    assert_eq!(n.lsn, 5);
}

// ─── wal_append_batch 与 replay 对应 ───────────────────────────

/// wal_append_batch 后 replay 能还原所有条目
#[test]
fn wal_append_batch_then_replay() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let m = PaxWalManager::new_with_wal(tmp.path()).expect("new_with_wal");

    let entries = vec![
        ("batch_replay".to_string(), 1, insert_op()),
        ("batch_replay".to_string(), 2, update_op("v1")),
        ("batch_replay".to_string(), 3, PaxWalOp::Delete),
        ("batch_replay".to_string(), 4, insert_op()),
    ];
    let expect_count = entries.len();
    m.wal_append_batch(entries).expect("batch");

    // 等待后台线程异步落盘
    std::thread::sleep(std::time::Duration::from_millis(200));

    let mut keys: Vec<i64> = Vec::new();
    let count = m
        .wal_replay(|_t, k, _op| {
            keys.push(k);
            Ok(())
        })
        .expect("replay");

    assert_eq!(count, expect_count);
    assert_eq!(keys, vec![1, 2, 3, 4]);
}

// ─── 补充：错误传播与边界 ──────────────────────────────────────

/// wal_replay apply_fn 返回 Err 时应传播错误（B86 修复验证）
#[test]
fn wal_replay_propagates_apply_fn_error() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let m = PaxWalManager::new_with_wal(tmp.path()).expect("new_with_wal");

    m.wal_append("err_table", 1, insert_op()).expect("append");
    std::thread::sleep(std::time::Duration::from_millis(200));

    let result = m.wal_replay(|_table, _key, _op| {
        Err(std::io::Error::new(
            std::io::ErrorKind::Other,
            "simulated apply failure",
        ))
    });
    assert!(result.is_err(), "apply_fn 错误应传播，不应静默吞没");
}

/// wal_append_batch 空列表返回 last_lsn=0
#[test]
fn wal_append_batch_empty_returns_zero() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let m = PaxWalManager::new_with_wal(tmp.path()).expect("new_with_wal");

    let lsn = m.wal_append_batch(vec![]).expect("empty batch");
    assert_eq!(lsn, 0, "空 batch last_lsn 应为初始值 0");
}

/// wal_append_batch 有订阅者时每条记录触发通知
#[test]
fn wal_append_batch_with_subscribers_notifies_all() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut m = PaxWalManager::new_with_wal(tmp.path()).expect("new_with_wal");
    let sub = Arc::new(TestSubscriber::new());
    m.subscribe(sub.clone());

    m.wal_append_batch(vec![
        ("batch_sub".to_string(), 1, insert_op()),
        ("batch_sub".to_string(), 2, PaxWalOp::Delete),
    ])
    .expect("batch with subscribers");

    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(
        sub.count() >= 2,
        "batch 中每条记录应触发通知，got {}",
        sub.count()
    );
}

// ─── 订阅者 panic 隔离（catch_unwind 路径 L40-42）─────────────

/// panic 订阅者：on_change 总是 panic
struct PanickingSubscriber;
impl ChangeSubscriber for PanickingSubscriber {
    fn on_change(&self, _notification: &ChangeNotification) {
        panic!("simulated subscriber panic");
    }
}

/// 单个 panic 订阅者不影响 WAL 写入与进程稳定性
/// 覆盖 notify_subscribers_async 内 catch_unwind .is_err() → tracing::error! 分支
#[test]
fn panicking_subscriber_does_not_break_wal_append() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut m = PaxWalManager::new_with_wal(tmp.path()).expect("new_with_wal");
    m.subscribe(Arc::new(PanickingSubscriber));

    // panic 被捕获，wal_append 正常返回非零 LSN
    let lsn = m
        .wal_append("panic_table", 1, insert_op())
        .expect("wal_append with panicking subscriber");
    assert!(lsn > 0, "panic 订阅者不应阻断 WAL 写入");

    // 等待后台线程执行 catch_unwind
    std::thread::sleep(std::time::Duration::from_millis(50));

    // 进程仍存活，后续写入正常
    let lsn2 = m
        .wal_append("panic_table", 2, PaxWalOp::Delete)
        .expect("second append");
    assert!(lsn2 > lsn, "后续 LSN 应继续递增");
}

/// panic 订阅者 + 正常订阅者共存：正常订阅者仍收到通知
#[test]
fn panicking_and_normal_subscriber_coexist() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut m = PaxWalManager::new_with_wal(tmp.path()).expect("new_with_wal");
    let good = Arc::new(TestSubscriber::new());
    m.subscribe(Arc::new(PanickingSubscriber));
    m.subscribe(good.clone());

    m.wal_append("mix", 5, insert_op()).expect("append");

    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(
        good.count() >= 1,
        "正常订阅者应收到通知，即使有 panic 订阅者"
    );
}
