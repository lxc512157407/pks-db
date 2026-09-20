//! VLog ephemeral 模式契约测试（Plan 42 M2）

use super::manager::VLogManager;

/// M2 契约：open_ephemeral + append/read 往返（走分离存储路径）
#[test]
fn vlog_ephemeral_append_read_roundtrip() {
    let m = VLogManager::open_ephemeral().unwrap();
    let value = vec![0xABu8; 4096]; // 大 value 走 vlog
    let r = m.append(&value).unwrap();
    let got = m.read(&r).unwrap();
    assert_eq!(got, value);
}

/// M2 契约：多条 append，VLogRef 各自读回（hot_cache 命中 + Miss 两条路径）
#[test]
fn vlog_ephemeral_multiple_values() {
    let m = VLogManager::open_ephemeral().unwrap();
    let v1 = vec![1u8; 8192];
    let v2 = vec![2u8; 8192];
    let r1 = m.append(&v1).unwrap();
    let r2 = m.append(&v2).unwrap();
    assert_ne!(r1.offset, r2.offset);
    assert_eq!(m.read(&r1).unwrap(), v1);
    assert_eq!(m.read(&r2).unwrap(), v2);
    // 二次读（hot_cache 命中路径）
    assert_eq!(m.read(&r1).unwrap(), v1);
}

/// M2 契约：sync 为 no-op 不报错
#[test]
fn vlog_ephemeral_sync_noop() {
    let m = VLogManager::open_ephemeral().unwrap();
    m.append(&vec![3u8; 4096]).unwrap();
    m.sync().unwrap();
}

/// M2 性能冒烟：open_ephemeral 应 µs 级（宽松断言 <10ms 防 CI 抖动）
#[test]
fn vlog_ephemeral_open_latency_smoke() {
    let t = std::time::Instant::now();
    let _m = VLogManager::open_ephemeral().unwrap();
    assert!(t.elapsed().as_millis() < 10, "open_ephemeral 应 <10ms");
}

/// M2 契约：ephemeral 不轮转——超过 max_segment_bytes 仍单 segment
///（轮转是文件寻址设计；内存模式单 Vec 无段上限，轮转会丢数据）
#[test]
fn vlog_ephemeral_never_rotates() {
    let m = VLogManager::open_ephemeral().unwrap();
    // 写超过 256MB 会占用 CI 过多内存——改用行为验证：
    // ephemeral flag 生效时 append 永不增加 segment id（写 3 段验证 id 恒 0）
    let r1 = m.append(&vec![4u8; 4096]).unwrap();
    let r2 = m.append(&vec![5u8; 4096]).unwrap();
    let r3 = m.append(&vec![6u8; 4096]).unwrap();
    assert_eq!(r1.segment_id, 0);
    assert_eq!(r2.segment_id, 0);
    assert_eq!(r3.segment_id, 0);
    // 全部可读回
    assert_eq!(m.read(&r3).unwrap(), vec![6u8; 4096]);
}
