//! bitcask::engine compact 全链路补测（plan41.1 P1 wave-2，2026-09-18）
//!
//! 缺口出处：grep 全仓零调用 `PksEngine::compact()` 的测试（gc_worker 的
//! compact_fn 是 manager 级回调，不经本函数）。compact + reset_storage_for_compact
//! （disk swap 分支 + namespace 重注册 + 索引清空）+ count 别名约 100 行零覆盖。
//! 大值（>SEPARATION_THRESHOLD）行顺带覆盖 compact 的 VLogInsert 还原臂与
//! read_kv_at 的 NeedRetry 大值重读路径。

use crate::bitcask::engine::PksEngine;
use crate::bitcask::vlog::SEPARATION_THRESHOLD;
use pks_common::storage_backend::StorageBackend as _;

fn open_engine(tag: &str) -> (tempfile::TempDir, PksEngine) {
    let dir = tempfile::Builder::new()
        .prefix(tag)
        .tempdir()
        .expect("tempdir");
    let e = PksEngine::open(&dir.path().join("eng")).expect("open");
    (dir, e)
}

/// compact 全链路：小值 + 大值（VLog 分离）+ 删除墓碑 + 覆盖 → 压实后数据正确
#[test]
fn compact_roundtrip_keeps_latest_and_drops_deleted() {
    let (_dir, e) = open_engine("pks_eng_compact");
    e.create_namespace("cns").unwrap();

    // 小值 3 行
    for i in 1..=3i64 {
        e.insert("cns", &i.to_le_bytes(), format!(r#"{{"v":{i}}}"#).as_bytes())
            .unwrap();
    }
    // 大值 1 行（>4096 → vLog 分离，journal 里是 VLogInsert 记录）
    let big_value = vec![b'x'; SEPARATION_THRESHOLD + 512];
    e.insert("cns", &9i64.to_le_bytes(), &big_value).unwrap();

    // 覆盖 1 号（旧版本成为垃圾）+ 删除 2 号（墓碑）
    e.insert("cns", &1i64.to_le_bytes(), br#"{"v":111}"#.as_slice()).unwrap();
    e.remove("cns", &2i64.to_le_bytes()).unwrap();
    e.flush().unwrap();

    e.compact().expect("compact 成功");

    // 压实后：最新值在、墓碑仍不可见、大值经 vLog 读回完整
    assert_eq!(
        e.get("cns", &1i64.to_le_bytes()).unwrap(),
        Some(br#"{"v":111}"#.to_vec()),
        "覆盖行取最新版本"
    );
    assert!(e.get("cns", &2i64.to_le_bytes()).unwrap().is_none(), "墓碑不复活");
    assert_eq!(
        e.get("cns", &3i64.to_le_bytes()).unwrap(),
        Some(br#"{"v":3}"#.to_vec())
    );
    assert_eq!(
        e.get("cns", &9i64.to_le_bytes()).unwrap(),
        Some(big_value.clone()),
        "VLog 分离大值压实后完整读回（VLogInsert 还原臂 + 大值 NeedRetry 重读）"
    );
    assert_eq!(e.count("cns").unwrap(), 3, "压实后行数 = 存活行数");

    // 压实结果持久化：重开（恢复 + ns 重注册）后数据一致
    let path = _dir.path().join("eng");
    drop(e);
    let e2 = PksEngine::open(&path).unwrap();
    assert_eq!(
        e2.get("cns", &1i64.to_le_bytes()).unwrap(),
        Some(br#"{"v":111}"#.to_vec()),
        "重开后压实数据持久（namespace 重注册分支）"
    );
    assert_eq!(e2.get("cns", &9i64.to_le_bytes()).unwrap(), Some(big_value));
}

/// 内存模式 compact：reset 走索引清空分支（无 swap）
#[test]
fn compact_memory_mode_clears_indexes() {
    let e = PksEngine::open_memory().expect("open_memory");
    e.create_namespace("mcns").unwrap();
    for i in 1..=5i64 {
        e.insert("mcns", &i.to_le_bytes(), format!(r#"{{"v":{i}}}"#).as_bytes())
            .unwrap();
    }
    e.remove("mcns", &5i64.to_le_bytes()).unwrap();
    e.compact().expect("内存模式 compact 成功");
    assert_eq!(e.count("mcns").unwrap(), 4);
    assert!(e.get("mcns", &5i64.to_le_bytes()).unwrap().is_none());
    assert_eq!(
        e.get("mcns", &1i64.to_le_bytes()).unwrap(),
        Some(br#"{"v":1}"#.to_vec())
    );
}

/// count / record_count 别名 + 未知 namespace 报错
#[test]
fn count_and_alias_and_unknown_ns() {
    let (_dir, e) = open_engine("pks_eng_count");
    e.create_namespace("cnt").unwrap();
    assert_eq!(e.count("cnt").unwrap(), 0, "空表 0 行");
    for i in 1..=4i64 {
        e.insert("cnt", &i.to_le_bytes(), br#"{"v":1}"#.as_slice()).unwrap();
    }
    e.flush().unwrap();
    assert_eq!(e.count("cnt").unwrap(), 4);
    assert_eq!(
        e.record_count("cnt").unwrap(),
        e.count("cnt").unwrap(),
        "record_count 是 count 别名"
    );
    assert!(e.count("no_such_ns").is_err(), "未知 namespace Err");
}
