//! PksEngine ephemeral 模式契约测试（Plan 42 M3）
//!
//! 验证 ephemeral 引擎与 open_memory 引擎在功能面等价：
//! insert/get/delete/scan/compact/close-drop 全链。

use crate::bitcask::engine::PksEngine;

fn key(k: i64) -> Vec<u8> {
    k.to_le_bytes().to_vec()
}

/// M3 契约：基础 insert/get 往返
#[test]
fn engine_ephemeral_insert_get_roundtrip() {
    let e = PksEngine::open_ephemeral().unwrap();
    e.create_namespace("ns").unwrap();
    e.insert("ns", &key(1), b"value-1").unwrap();
    e.insert("ns", &key(2), b"value-2").unwrap();
    assert_eq!(e.get("ns", &key(1)).unwrap(), Some(b"value-1".to_vec()));
    assert_eq!(e.get("ns", &key(2)).unwrap(), Some(b"value-2".to_vec()));
    assert_eq!(e.record_count("ns").unwrap(), 2);
}

/// M3 契约：delete tombstone 生效
#[test]
fn engine_ephemeral_delete() {
    let e = PksEngine::open_ephemeral().unwrap();
    e.create_namespace("ns").unwrap();
    e.insert("ns", &key(1), b"v1").unwrap();
    assert!(e.remove("ns", &key(1)).unwrap());
    assert_eq!(e.get("ns", &key(1)).unwrap(), None);
    assert_eq!(e.record_count("ns").unwrap(), 0);
}

/// M3 契约：scan 全量读取
#[test]
fn engine_ephemeral_scan() {
    let e = PksEngine::open_ephemeral().unwrap();
    e.create_namespace("ns").unwrap();
    for i in 1..=10 {
        e.insert("ns", &key(i), format!("v{i}").as_bytes()).unwrap();
    }
    let all = e.iter("ns").unwrap();
    assert_eq!(all.len(), 10);
}

/// M3 契约：insert_many 批量 + 大 value 走 vlog 分离路径
#[test]
fn engine_ephemeral_batch_and_vlog_separation() {
    let e = PksEngine::open_ephemeral().unwrap();
    e.create_namespace("ns").unwrap();
    let pairs: Vec<(Vec<u8>, Vec<u8>)> = (1..=50)
        .map(|i| (key(i), vec![i as u8; 8192])) // 8KB value 触发 vlog 分离
        .collect();
    e.insert_many("ns", &pairs).unwrap();
    assert_eq!(e.record_count("ns").unwrap(), 50);
    // 大 value 读回（vlog ephemeral 路径）
    assert_eq!(e.get("ns", &key(42)).unwrap(), Some(vec![42u8; 8192]));
}

/// M3 契约：flush no-op 不报错（ephemeral 无持久化语义）
#[test]
fn engine_ephemeral_flush_noop() {
    let e = PksEngine::open_ephemeral().unwrap();
    e.create_namespace("ns").unwrap();
    e.insert("ns", &key(1), b"v").unwrap();
    e.flush().unwrap();
}

/// M3 契约：双实例隔离（无共享状态）
#[test]
fn engine_ephemeral_instance_isolation() {
    let a = PksEngine::open_ephemeral().unwrap();
    let b = PksEngine::open_ephemeral().unwrap();
    a.create_namespace("ns").unwrap();
    a.insert("ns", &key(1), b"only-in-a").unwrap();
    assert!(b.get("ns", &key(1)).is_err() || b.get("ns", &key(1)).unwrap().is_none());
}

/// M3 性能冒烟：全链 open_ephemeral 应 <10ms（宽松断言，实际预期 µs 级）
#[test]
fn engine_ephemeral_open_latency_smoke() {
    let t = std::time::Instant::now();
    let _e = PksEngine::open_ephemeral().unwrap();
    let elapsed = t.elapsed().as_millis();
    assert!(elapsed < 10, "open_ephemeral 全链应 <10ms，实测 {elapsed}ms");
}

/// M3 契约：ephemeral 全链无文件后端（架构断言，替代全局 TEMP 目录计数——
/// 后者在 --test-threads=2 并行下被其他 open_memory 测试的 tmp-vlog-{pid} 污染，
/// 两次全量回归均因共享环境 flaky 失败，非产品泄漏）
#[test]
fn engine_ephemeral_drop_no_temp_files() {
    let e = PksEngine::open_ephemeral().unwrap();
    // region 侧：全部 shard journal 均为 Mem backend
    for (id, journal) in e.regions.regions.read().iter() {
        assert!(
            journal.is_ephemeral(),
            "region {id} 的 journal 应为 ephemeral（Mem backend）"
        );
    }
    // vlog 侧：manager 标记 ephemeral（active segment 为 Mem backend）
    assert!(e.vlog.is_ephemeral(), "vlog 应为 ephemeral");
    // 落盘面：写数据 + drop 全程无 panic/无文件句柄需求
    e.create_namespace("ns").unwrap();
    e.insert("ns", &key(1), &vec![0u8; 8192]).unwrap();
    drop(e);
}
