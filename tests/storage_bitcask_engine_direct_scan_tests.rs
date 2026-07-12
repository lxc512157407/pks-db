//! storage::bitcask::engine::direct_scan 覆盖率驱动集成测试
//!
//! 对标源文件：src/storage/bitcask/engine/direct_scan.rs（149 行）。
//!
//! 覆盖目标函数：
//! - `for_each_value_direct` — pub，含 fallback 分支（direct_index=None）与 direct 分支
//! - `for_each_value_at_ptrs` — pub，按 offset 列表迭代
//! - `has_sorted_index` — pub，空字段守卫 + zone 查询
//! - `deliver_value_from_slice` — pub(crate)，通过上述两个公开入口间接覆盖：
//!     * slice.len() < header_size → 静默 return
//!     * ns_id != expected_ns → 静默 return（跨命名空间隔离）
//!     * tombstone 过滤（key 不在 live_keys 中）→ 静默 return
//!     * TAG_VLOG_INSERT 分支（大 value 分离存储）
//!     * TAG_INSERT 分支（行内存储）
//!     * value_len == 0 子分支（空 value 交付 &[]）
//!
//! 对标铁律 16（集成测试放 tests/）+ 铁律 17（AAA + 精确断言 + proptest 不变量）。

use pks_db::storage::bitcask::format::{FRAME_HEADER_SIZE, TAG_ENCRYPTED_BIT, TAG_INSERT, TAG_DELETE, TAG_UPDATE, TAG_REMOVE, TAG_VLOG_INSERT, TAG_NAMESPACE, MAGIC, PAYLOAD_OFFSET};
use pks_db::storage::bitcask::engine::{EngineError, PksEngine};

// ====================================================================
// 辅助函数
// ====================================================================

/// 构造一个 8 字节 i64 LE 主键（命中 DirectIndex 路径）。
fn i64_key(n: i64) -> [u8; 8] {
    n.to_le_bytes()
}

/// 构造已含一个命名空间 `ns` 的引擎。
fn engine_with_ns() -> PksEngine {
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine
        .create_namespace("ns")
        .expect("create_namespace 失败");
    engine
}

/// 刷新 GroupCommit 缓冲并刷新 mmap 视图。
///
/// `for_each_value_at_ptrs` 直接走 `read_zero_copy`，没有 `read_value_at` 的回退路径。
/// 新插入的数据停留在 journal 的 batch_buf 中尚未落盘时，mmap 视图仍指向旧长度，
/// `read_zero_copy` 会以 "truncated" 错误静默跳过该 offset（无回调）。
///
/// 通过先 `flush()` 落盘 + 一次 `get()` 触发 `ensure_mmap` 重建 mmap，使后续
/// `for_each_value_at_ptrs` 的零拷贝读能在最新 mmap 视图中找到完整记录。
fn flush_and_prime(engine: &PksEngine, ns: &str, key: &[u8]) {
    let _ = engine.flush();
    let _ = engine.get(ns, key);
}

// ====================================================================
// has_sorted_index
// ====================================================================

/// 空字段名 → 立即返回 false（守卫分支，direct_scan.rs L118-119）。
#[test]
fn has_sorted_index_empty_field_returns_false() {
    // Arrange
    let engine = engine_with_ns();

    // Act
    let has = engine.has_sorted_index("");

    // Assert — 守卫直接返回，不查询 regions
    assert!(!has, "空字段名应立即返回 false");
}

/// 不存在的字段 → false（regions.metas 遍历后无匹配）。
#[test]
fn has_sorted_index_unknown_field_returns_false() {
    // Arrange
    let engine = engine_with_ns();

    // Act
    let has = engine.has_sorted_index("nonexistent_field_xyz");

    // Assert — open_memory 模式下 regions 无 zone 字段
    assert!(!has, "未注册的字段应返回 false");
}

/// 字段名含特殊字符但仍非空 → false（不 panic、不返回 true）。
#[test]
fn has_sorted_index_special_chars_field_returns_false() {
    // Arrange
    let engine = engine_with_ns();

    // Act
    let has = engine.has_sorted_index("field.with/special\\chars");

    // Assert
    assert!(!has);
}

// ====================================================================
// for_each_value_at_ptrs
// ====================================================================

/// 空 offset 列表 → 回调不被调用，返回 Ok（边界）。
#[test]
fn for_each_value_at_ptrs_empty_offsets_is_noop() {
    // Arrange
    let engine = engine_with_ns();
    let mut called = 0usize;

    // Act
    let res = engine.for_each_value_at_ptrs("ns", &[], |_| called += 1);

    // Assert
    assert!(res.is_ok(), "空 offset 列表应返回 Ok");
    assert_eq!(called, 0, "回调不应被调用");
}

/// 单条有效 offset → 回调被调用一次，内容等于插入值。
#[test]
fn for_each_value_at_ptrs_single_offset_delivers_value() {
    // Arrange
    let engine = engine_with_ns();
    let offset = engine
        .insert("ns", &i64_key(1), b"hello")
        .expect("insert 失败");
    flush_and_prime(&engine, "ns", &i64_key(1));
    let mut got: Vec<Vec<u8>> = Vec::new();

    // Act
    engine
        .for_each_value_at_ptrs("ns", &[offset], |v| got.push(v.to_vec()))
        .expect("扫描失败");

    // Assert
    assert_eq!(got.len(), 1, "应恰好交付 1 条值");
    assert_eq!(got[0], b"hello", "交付的值应与写入一致");
}

/// 多条有效 offset → 全部交付。
#[test]
fn for_each_value_at_ptrs_multiple_offsets_deliver_all() {
    // Arrange
    let engine = engine_with_ns();
    let off1 = engine.insert("ns", &i64_key(1), b"v1").expect("insert 1");
    let off2 = engine.insert("ns", &i64_key(2), b"v2").expect("insert 2");
    let off3 = engine.insert("ns", &i64_key(3), b"v3").expect("insert 3");
    flush_and_prime(&engine, "ns", &i64_key(1));
    let mut got: Vec<Vec<u8>> = Vec::new();

    // Act
    engine
        .for_each_value_at_ptrs("ns", &[off1, off2, off3], |v| got.push(v.to_vec()))
        .expect("扫描失败");

    // Assert — 3 条全部交付
    assert_eq!(got.len(), 3, "应交付全部 3 条");
    assert!(got.contains(&b"v1".to_vec()));
    assert!(got.contains(&b"v2".to_vec()));
    assert!(got.contains(&b"v3".to_vec()));
}

/// 不存在的命名空间 → 返回 NamespaceNotFound 错误（错误传播分支）。
#[test]
fn for_each_value_at_ptrs_unknown_namespace_errors() {
    // Arrange
    let engine = engine_with_ns();

    // Act
    let res = engine.for_each_value_at_ptrs("missing_ns", &[], |_| {});

    // Assert
    assert!(res.is_err(), "不存在的命名空间应返回 Err");
    assert!(
        matches!(res.unwrap_err(), EngineError::NamespaceNotFound(_)),
        "期望 NamespaceNotFound 错误"
    );
}

/// 越界 offset（u64::MAX）→ 不 panic，回调不被调用。
#[test]
fn for_each_value_at_ptrs_bogus_offset_does_not_panic() {
    // Arrange
    let engine = engine_with_ns();
    let _ = engine.insert("ns", &i64_key(1), b"valid").expect("insert");
    let mut called = 0usize;

    // Act — u64::MAX 远超任何真实 region 长度
    let res = engine.for_each_value_at_ptrs("ns", &[u64::MAX], |_| called += 1);

    // Assert — 不 panic、返回 Ok、回调未被调用
    assert!(res.is_ok(), "越界 offset 不应导致 Err");
    assert_eq!(called, 0, "越界 offset 不应触发回调");
}

/// offset=0（指向 namespace 声明记录）→ 被 tombstone 过滤静默跳过。
#[test]
fn for_each_value_at_ptrs_offset_zero_is_silently_skipped() {
    // Arrange — open_memory 模式下，offset 0 是 namespace 声明记录
    let engine = engine_with_ns();
    let _ = engine
        .insert("ns", &i64_key(1), b"real-value")
        .expect("insert");
    let mut called = 0usize;

    // Act — offset=0 是命名空间记录，其 key 是命名空间名而非 live_key
    engine
        .for_each_value_at_ptrs("ns", &[0u64], |_| called += 1)
        .expect("扫描失败");

    // Assert — 命名空间记录的 key 不在 live_keys 中，被 tombstone 过滤
    assert_eq!(called, 0, "offset=0 处的 namespace 记录应被 tombstone 过滤");
}

/// 空 value（b""）→ 交付 &[]（deliver_value_from_slice 中 value_len==0 分支）。
#[test]
fn for_each_value_at_ptrs_empty_value_delivers_empty_slice() {
    // Arrange
    let engine = engine_with_ns();
    let offset = engine.insert("ns", &i64_key(1), b"").expect("insert 失败");
    flush_and_prime(&engine, "ns", &i64_key(1));
    let mut got: Vec<Vec<u8>> = Vec::new();

    // Act
    engine
        .for_each_value_at_ptrs("ns", &[offset], |v| got.push(v.to_vec()))
        .expect("扫描失败");

    // Assert — 空 value 走 value_len==0 分支，交付空切片
    assert_eq!(got.len(), 1, "应交付 1 条空 value");
    assert!(got[0].is_empty(), "交付的 value 应为空切片");
}

/// 大 value（≥ SEPARATION_THRESHOLD=4096B）触发 VLog 分离 → 仍能正确读回。
#[test]
fn for_each_value_at_ptrs_large_value_uses_vlog_path() {
    // Arrange — value 长度 ≥ 4096 触发 VLog 分离存储（TAG_VLOG_INSERT）
    let engine = engine_with_ns();
    let big_value = vec![0xABu8; 5000];
    let offset = engine
        .insert("ns", &i64_key(42), &big_value)
        .expect("insert 大 value 失败");
    flush_and_prime(&engine, "ns", &i64_key(42));
    let mut got: Vec<Vec<u8>> = Vec::new();

    // Act
    engine
        .for_each_value_at_ptrs("ns", &[offset], |v| got.push(v.to_vec()))
        .expect("扫描失败");

    // Assert — VLog 路径正确读取分离存储的大 value
    assert_eq!(got.len(), 1, "VLog 路径应交付 1 条 value");
    assert_eq!(got[0].len(), 5000, "大 value 长度应一致");
    assert_eq!(got[0], big_value, "大 value 内容应一致");
}

// ====================================================================
// for_each_value_direct
// ====================================================================

/// 未启用 direct_index → 走 fallback 分支（self.for_each_value 兜底）。
#[test]
fn for_each_value_direct_fallback_without_direct_index() {
    // Arrange — 默认 direct_index=None
    let engine = engine_with_ns();
    engine.insert("ns", b"key-a", b"val-a").expect("insert 1");
    engine.insert("ns", b"key-b", b"val-b").expect("insert 2");
    let mut got: Vec<Vec<u8>> = Vec::new();

    // Act — direct_index=None，走 fallback 分支调用 for_each_value
    engine
        .for_each_value_direct("ns", |v| got.push(v.to_vec()))
        .expect("fallback 扫描失败");

    // Assert — fallback 应交付全部记录
    assert_eq!(got.len(), 2, "fallback 路径应交付全部 2 条");
    assert!(got.contains(&b"val-a".to_vec()));
    assert!(got.contains(&b"val-b".to_vec()));
}

/// 启用 direct_index 后 → 走 direct 分支（collect_offsets + deliver_value_from_slice）。
#[test]
fn for_each_value_direct_with_direct_index() {
    // Arrange — 用 8 字节 i64 主键，enable_direct_index 会收集它们的 offset
    let engine = engine_with_ns();
    engine.insert("ns", &i64_key(1), b"one").expect("insert 1");
    engine.insert("ns", &i64_key(2), b"two").expect("insert 2");
    engine
        .insert("ns", &i64_key(3), b"three")
        .expect("insert 3");
    engine
        .enable_direct_index("ns", 1024)
        .expect("enable_direct_index 失败");
    let mut got: Vec<Vec<u8>> = Vec::new();

    // Act — direct_index=Some，走 direct 迭代路径
    engine
        .for_each_value_direct("ns", |v| got.push(v.to_vec()))
        .expect("direct 扫描失败");

    // Assert — direct 路径应交付全部 3 条
    assert_eq!(got.len(), 3, "direct 路径应交付 3 条");
    assert!(got.contains(&b"one".to_vec()));
    assert!(got.contains(&b"two".to_vec()));
    assert!(got.contains(&b"three".to_vec()));
}

/// direct 路径：启用 direct_index 后再插入新值 → refresh_direct_index 同步。
#[test]
fn for_each_value_direct_picks_up_inserts_after_enable() {
    // Arrange
    let engine = engine_with_ns();
    engine
        .insert("ns", &i64_key(1), b"first")
        .expect("insert 1");
    engine.enable_direct_index("ns", 1024).expect("enable");
    // 启用后再插入 → refresh_direct_index 在 insert 路径同步刷新
    engine
        .insert("ns", &i64_key(2), b"second")
        .expect("insert 2");
    let mut got: Vec<Vec<u8>> = Vec::new();

    // Act
    engine
        .for_each_value_direct("ns", |v| got.push(v.to_vec()))
        .expect("扫描失败");

    // Assert — 后插入的也应被 direct 扫描到
    assert!(got.contains(&b"first".to_vec()), "启用前的记录应保留");
    assert!(got.contains(&b"second".to_vec()), "启用后插入的记录应可见");
}

/// 不存在的命名空间 → 返回 NamespaceNotFound（错误传播）。
#[test]
fn for_each_value_direct_unknown_namespace_errors() {
    // Arrange
    let engine = engine_with_ns();

    // Act
    let res = engine.for_each_value_direct("nope", |_| {});

    // Assert
    assert!(res.is_err());
    assert!(matches!(
        res.unwrap_err(),
        EngineError::NamespaceNotFound(_)
    ));
}

/// 空命名空间（无记录）→ 返回 Ok，回调不被调用。
#[test]
fn for_each_value_direct_empty_namespace_is_noop() {
    // Arrange
    let engine = engine_with_ns();
    let mut called = 0usize;

    // Act
    let res = engine.for_each_value_direct("ns", |_| called += 1);

    // Assert
    assert!(res.is_ok());
    assert_eq!(called, 0, "空命名空间不应触发回调");
}

/// 删除 key 后再 direct 扫描 → 该 key 的 offset 被 tombstone 过滤。
#[test]
fn for_each_value_direct_filters_deleted_keys() {
    // Arrange — 插入 2 条，删除其中 1 条
    let engine = engine_with_ns();
    engine.insert("ns", &i64_key(1), b"keep").expect("insert 1");
    let _off_removed = engine
        .insert("ns", &i64_key(2), b"remove")
        .expect("insert 2");
    let removed = engine.remove("ns", &i64_key(2)).expect("remove 失败");
    assert!(removed, "remove 应回 true");
    engine.enable_direct_index("ns", 1024).expect("enable");
    let mut got: Vec<Vec<u8>> = Vec::new();

    // Act — direct_index 仍持有被删 key 的旧 offset，
    // 但 deliver_value_from_slice 的 tombstone 过滤应跳过它
    engine
        .for_each_value_direct("ns", |v| got.push(v.to_vec()))
        .expect("扫描失败");

    // Assert — 仅保留下未被删除的 key
    assert_eq!(got.len(), 1, "被删除的 key 应被 tombstone 过滤");
    assert_eq!(got[0], b"keep", "仅保留未删除的记录");
}

// ====================================================================
// 跨命名空间隔离（deliver_value_from_slice 的 ns_id 校验分支）
// ====================================================================

/// for_each_value_at_ptrs 在 ns_B 上传 ns_A 的 offset → ns_id 不匹配，静默跳过。
#[test]
fn for_each_value_at_ptrs_filters_other_namespace_offsets() {
    // Arrange — 两个命名空间
    let engine = PksEngine::open_memory().expect("open");
    engine.create_namespace("ns_a").expect("create a");
    engine.create_namespace("ns_b").expect("create b");
    let off_a = engine
        .insert("ns_a", &i64_key(1), b"in-a")
        .expect("insert a");
    let _ = engine.flush();
    let _ = engine.get("ns_a", &i64_key(1)); // prime mmap for ns_a
    let mut got_b: Vec<Vec<u8>> = Vec::new();

    // Act — 在 ns_b 的扫描上下传 ns_a 的 offset
    engine
        .for_each_value_at_ptrs("ns_b", &[off_a], |v| got_b.push(v.to_vec()))
        .expect("扫描失败");

    // Assert — off_a 的记录 ns_id=ns_a.id，与 expected_ns=ns_b.id 不匹配，被过滤
    assert_eq!(got_b.len(), 0, "其他命名空间的 offset 应被 ns_id 过滤");
}

// ====================================================================
// 不变量（proptest）
// ====================================================================

use proptest::prelude::*;

proptest! {
    /// 不变量：对任意 i64 主键集合，for_each_value_at_ptrs 用真实 offset 列表
    /// 交付的 value 数量 == 写入数量，且每个 value 与写入一致。
    #[test]
    fn for_each_at_ptrs_delivers_all_inserted_values(
        n in 1usize..20,
    ) {
        // Arrange — 写入 n 条不同主键的记录
        let engine = PksEngine::open_memory().expect("open");
        engine.create_namespace("ns").expect("create");
        let mut expected: Vec<Vec<u8>> = Vec::with_capacity(n);
        let mut offsets: Vec<u64> = Vec::with_capacity(n);
        for i in 1..=n as i64 {
            let val = format!("value-{i}").into_bytes();
            let off = engine.insert("ns", &i64_key(i), &val).expect("insert");
            offsets.push(off);
            expected.push(val);
        }
        // 刷新 + prime mmap（for_each_value_at_ptrs 无 fallback，需要 mmap 已包含数据）
        let _ = engine.flush();
        let _ = engine.get("ns", &i64_key(1));
        let mut got: Vec<Vec<u8>> = Vec::new();

        // Act
        engine
            .for_each_value_at_ptrs("ns", &offsets, |v| got.push(v.to_vec()))
            .expect("扫描");

        // Assert — 数量一致 + 内容集合一致（顺序不保证）
        prop_assert_eq!(got.len(), n, "应交付全部 n 条");
        for v in &expected {
            prop_assert!(got.contains(v), "缺失 value: {:?}", v);
        }
    }

    /// 不变量：has_sorted_index 对空字符串恒返回 false（守卫分支必须稳定）。
    #[test]
    fn has_sorted_index_empty_always_false(
        _n in 0usize..5,
    ) {
        // Arrange
        let engine = engine_with_ns();

        // Act
        let has = engine.has_sorted_index("");

        // Assert
        prop_assert!(!has, "空字段名必须恒返回 false");
    }
}
