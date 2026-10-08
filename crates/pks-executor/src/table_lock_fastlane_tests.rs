//! plan53 §2.2 快车道行为契约（2026-10-08）：写集 key 交集仲裁。
//!
//! 契约：
//! 1. 双方 key 集齐备且无交集 → 并行获取（不排队）；
//! 2. 有交集 → 排队（照旧超时）；
//! 3. 任一方无 key 集（旧调用面）→ 照旧排队（保守正确）；
//! 4. 快车道持有者与**后续**有交集请求互斥（fastlane 集合参与仲裁）；
//! 5. 自动提交写在持时，快车道不生效（语句级原子无 key 语义）；
//! 6. 快车道 guard drop 后对称摘除，主持有者不受影响；
//! 7. **空切片 = 写集未知**（提取失败）→ 与 None 同义保守排队——空集与
//!    任何集 disjoint 恒真，绝不能当"无冲突"放行。

use crate::table_lock::TxnTableLock;
use std::sync::Arc;
use std::time::Duration;

#[test]
fn disjoint_key_sets_run_parallel() {
    let lock = Arc::new(TxnTableLock::new());
    let _w1 = lock
        .try_write_for_keys(Some("t1"), Duration::from_secs(1), Some(&[1, 2, 3]))
        .expect("t1 主持有");
    // t2 写不同 key：快车道命中，立即获取（不排队）
    let w2 = lock.try_write_for_keys(Some("t2"), Duration::from_millis(100), Some(&[7, 8]));
    assert!(
        w2.is_ok(),
        "key 无交集必须并行获取（快车道核心契约）"
    );
}

#[test]
fn intersecting_key_sets_still_serialize() {
    let lock = Arc::new(TxnTableLock::new());
    let _w1 = lock
        .try_write_for_keys(Some("t1"), Duration::from_secs(1), Some(&[1, 2, 3]))
        .unwrap();
    // t2 写交集 key：排队（超时）
    let w2 = lock.try_write_for_keys(Some("t2"), Duration::from_millis(100), Some(&[3, 9]));
    assert!(w2.is_err(), "key 有交集必须串行（RMW 正确性底线）");
}

#[test]
fn missing_key_set_falls_back_to_serialize() {
    let lock = Arc::new(TxnTableLock::new());
    // 持有者带 key，等待者不带（旧调用面）
    let _w1 = lock
        .try_write_for_keys(Some("t1"), Duration::from_secs(1), Some(&[1]))
        .unwrap();
    let w2 = lock.try_write_for(Some("t2"), Duration::from_millis(100));
    assert!(w2.is_err(), "等待方无 key 集 → 保守排队");
    // 反向：持有者不带 key，等待者带
    drop(_w1);
    let _w3 = lock.try_write_for(Some("t3"), Duration::from_secs(1)).unwrap();
    let w4 = lock.try_write_for_keys(Some("t4"), Duration::from_millis(100), Some(&[9]));
    assert!(w4.is_err(), "持有方无 key 集 → 保守排队");
}

#[test]
fn fastlane_holder_blocks_later_intersecting_request() {
    let lock = Arc::new(TxnTableLock::new());
    let _w1 = lock
        .try_write_for_keys(Some("t1"), Duration::from_secs(1), Some(&[1, 2]))
        .unwrap();
    let _w2 = lock
        .try_write_for_keys(Some("t2"), Duration::from_secs(1), Some(&[5]))
        .expect("t2 与 t1 无交集 → 快车道");
    // t3 与快车道持有者 t2 交集 → 排队（fastlane 集合参与仲裁）
    let w3 = lock.try_write_for_keys(Some("t3"), Duration::from_millis(100), Some(&[5, 6]));
    assert!(w3.is_err(), "与快车道持有者 key 交集必须排队");
    // t4 与两者都无交集 → 三方并行
    let w4 = lock.try_write_for_keys(Some("t4"), Duration::from_millis(100), Some(&[9]));
    assert!(w4.is_ok(), "与全部持有者无交集 → 继续并行");
}

#[test]
fn autocommit_writer_blocks_fastlane() {
    let lock = Arc::new(TxnTableLock::new());
    let _aw = lock.try_write_for(None, Duration::from_secs(1)).unwrap();
    let w = lock.try_write_for_keys(Some("t1"), Duration::from_millis(100), Some(&[1]));
    assert!(
        w.is_err(),
        "自动提交写持锁时快车道不生效（语句级原子无 key 语义，保守互斥）"
    );
}

#[test]
fn empty_key_set_falls_back_to_serialize() {
    let lock = Arc::new(TxnTableLock::new());
    // 持有者带 key，等待者带**空切片**（提取失败：arrow 载荷/任一行缺 PK）
    let _w1 = lock
        .try_write_for_keys(Some("t1"), Duration::from_secs(1), Some(&[1]))
        .unwrap();
    let w2 = lock.try_write_for_keys(Some("t2"), Duration::from_millis(100), Some(&[]));
    assert!(
        w2.is_err(),
        "空切片 = 写集未知，必须保守排队（不得因空集 disjoint 恒真误上快车道）"
    );
    // 反向：持有者空切片（写集未知）→ 等待者也不得快车道
    drop(_w1);
    let _w3 = lock
        .try_write_for_keys(Some("t3"), Duration::from_secs(1), Some(&[]))
        .unwrap();
    let w4 = lock.try_write_for_keys(Some("t4"), Duration::from_millis(100), Some(&[9]));
    assert!(w4.is_err(), "持有者写集未知 → 等待者保守排队");
}

#[test]
fn fastlane_drop_is_symmetric() {
    let lock = Arc::new(TxnTableLock::new());
    let _w1 = lock
        .try_write_for_keys(Some("t1"), Duration::from_secs(1), Some(&[1, 2]))
        .unwrap();
    let w2 = lock
        .try_write_for_keys(Some("t2"), Duration::from_secs(1), Some(&[5]))
        .expect("t2 快车道");
    drop(w2); // 快车道持有者释放
    // t3 现在可与 t2 的旧 key 集获取（t2 已摘除，不再参与仲裁）
    let w3 = lock.try_write_for_keys(Some("t3"), Duration::from_millis(100), Some(&[5, 6]));
    assert!(w3.is_ok(), "快车道释放后其 key 集退出仲裁");
    // 主持有者 t1 不受快车道释放影响
    let w4 = lock.try_write_for_keys(Some("t4"), Duration::from_millis(100), Some(&[1]));
    assert!(w4.is_err(), "主持有者 t1 的交集仍排队（t1 未释放）");
}
