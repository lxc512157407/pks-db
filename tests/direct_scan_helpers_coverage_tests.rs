//! storage::bitcask::engine::direct_scan_helpers.rs 专项覆盖测试
//!
//! 对标源文件：src/storage/bitcask/engine/direct_scan_helpers.rs（227 行）。
//!
//! 覆盖目标函数：
//! - `scan_direct_foreach` — pub，mmap 跨 region 预取扫描，要求 DirectIndex 启用
//! - `reload_mmap_for_region` — private，经 scan_direct_foreach 间接覆盖
//! - `prefetch_next_record` — private x86_64，经 scan_direct_foreach 间接覆盖
//! - `process_vlog_insert` — private，VLog 分离值解析
//! - `process_inline_insert` — private，行内值解析
//! - `compute_region_max` — private free fn，region 偏移预计算
//!
//! 数据格式：scan_direct_foreach 回调 `(i64, u8, &[u8])` 中
//! - i64 key 从 value 的 bytes[1..9] 提取（LE）
//! - u8 fmt = value[0]，必须为 FORMAT_BINCODE(0x01) 或 FORMAT_V2(0x02)
//! - &[u8] payload = value[9..]
//! 故测试需构造 `[fmt][8-byte key LE][payload]` 格式的 value。

use pks_db::storage::bitcask::engine::{EngineError, PksEngine};
use pks_db::storage::bitcask::format::{FORMAT_BINCODE, FORMAT_V2};

// ====================================================================
// 辅助函数
// ====================================================================

/// 构造 8 字节 i64 LE 主键（命中 DirectIndex 路径）
fn i64_key(n: i64) -> [u8; 8] {
    n.to_le_bytes()
}

/// 构造 scan_direct_foreach 可解析的结构化 value：
/// `[fmt][i64 key LE][payload]`
fn make_structured_value(key: i64, fmt: u8, payload: &[u8]) -> Vec<u8> {
    let mut value = Vec::with_capacity(1 + 8 + payload.len());
    value.push(fmt);
    value.extend_from_slice(&key.to_le_bytes());
    value.extend_from_slice(payload);
    value
}

/// 刷新 + prime mmap（scan_direct_foreach 需 mmap 已包含数据）
fn flush_and_prime(engine: &PksEngine, ns: &str, key: &[u8]) {
    let _ = engine.flush();
    let _ = engine.get(ns, key);
}

/// 构造已含命名空间 `ns` 的引擎
fn engine_with_ns() -> PksEngine {
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine
        .create_namespace("ns")
        .expect("create_namespace 失败");
    engine
}

// ====================================================================
// scan_direct_foreach — 错误路径与边界
// ====================================================================

/// 不存在的命名空间 → NamespaceNotFound（get_ns_runtime 错误传播）
#[test]
fn scan_direct_foreach_unknown_namespace_errors() {
    let engine = engine_with_ns();
    let result = engine.scan_direct_foreach("ghost", |_, _, _| {});
    assert!(result.is_err());
    assert!(matches!(
        result.unwrap_err(),
        EngineError::NamespaceNotFound(_)
    ));
}

/// 命名空间存在但未启用 DirectIndex → NamespaceNotFound
/// （di_guard.as_ref() 返回 None 时，源码返回 NamespaceNotFound 错误）
#[test]
fn scan_direct_foreach_without_direct_index_errors() {
    let engine = engine_with_ns();
    let result = engine.scan_direct_foreach("ns", |_, _, _| {});
    assert!(result.is_err());
    assert!(matches!(
        result.unwrap_err(),
        EngineError::NamespaceNotFound(_)
    ));
}

/// 启用 DirectIndex 但无数据 → Ok，回调不触发
/// （collect_offsets 返回空 → 早返回 Ok）
#[test]
fn scan_direct_foreach_empty_with_direct_index_is_noop() {
    let engine = engine_with_ns();
    engine.enable_direct_index("ns", 1024).expect("enable");
    let mut called = 0usize;
    let result = engine.scan_direct_foreach("ns", |_, _, _| called += 1);
    assert!(result.is_ok());
    assert_eq!(called, 0);
}

// ====================================================================
// scan_direct_foreach — FORMAT_V2 行内值路径（process_inline_insert）
// ====================================================================

/// FORMAT_V2 值：回调收到正确的 (key, fmt, payload)
#[test]
fn scan_direct_foreach_v2_value_delivers_correct_triple() {
    let engine = engine_with_ns();
    let val = make_structured_value(42, FORMAT_V2, b"hello-payload");
    engine.insert("ns", &i64_key(42), &val).expect("insert");
    flush_and_prime(&engine, "ns", &i64_key(42));
    engine.enable_direct_index("ns", 1024).expect("enable");

    let mut got_key = 0i64;
    let mut got_fmt = 0u8;
    let mut got_data = Vec::new();
    engine
        .scan_direct_foreach("ns", |k, f, d| {
            got_key = k;
            got_fmt = f;
            got_data = d.to_vec();
        })
        .expect("scan");

    assert_eq!(got_key, 42, "key 应为 42");
    assert_eq!(got_fmt, FORMAT_V2, "fmt 应为 FORMAT_V2");
    assert_eq!(got_data, b"hello-payload", "payload 应一致");
}

/// FORMAT_BINCODE 值：回调收到正确的 (key, fmt, payload)
#[test]
fn scan_direct_foreach_bincode_value_delivers_correct_triple() {
    let engine = engine_with_ns();
    let val = make_structured_value(7, FORMAT_BINCODE, b"bin-data");
    engine.insert("ns", &i64_key(7), &val).expect("insert");
    flush_and_prime(&engine, "ns", &i64_key(7));
    engine.enable_direct_index("ns", 1024).expect("enable");

    let mut got_key = 0i64;
    let mut got_fmt = 0u8;
    let mut got_data = Vec::new();
    engine
        .scan_direct_foreach("ns", |k, f, d| {
            got_key = k;
            got_fmt = f;
            got_data = d.to_vec();
        })
        .expect("scan");

    assert_eq!(got_key, 7);
    assert_eq!(got_fmt, FORMAT_BINCODE);
    assert_eq!(got_data, b"bin-data");
}

/// 多条 FORMAT_V2 值 → 每条都触发回调
#[test]
fn scan_direct_foreach_multiple_v2_values_all_delivered() {
    let engine = engine_with_ns();
    for i in 1..=5 {
        let val = make_structured_value(i, FORMAT_V2, format!("payload-{i}").as_bytes());
        engine.insert("ns", &i64_key(i), &val).expect("insert");
    }
    flush_and_prime(&engine, "ns", &i64_key(1));
    engine.enable_direct_index("ns", 1024).expect("enable");

    let mut keys = Vec::new();
    engine
        .scan_direct_foreach("ns", |k, _f, _d| keys.push(k))
        .expect("scan");

    assert_eq!(keys.len(), 5, "应交付全部 5 条");
    for i in 1..=5 {
        assert!(keys.contains(&i), "key {i} 应在结果中");
    }
}

// ====================================================================
// scan_direct_foreach — 非 structured value（fmt 不匹配）
// ====================================================================

/// 值首字节不是 FORMAT_BINCODE/V2 → 回调不触发（process_inline_insert 内 fmt 检查）
#[test]
fn scan_direct_foreach_unknown_format_skips_callback() {
    let engine = engine_with_ns();
    // value 首字节 = 0xFF（非法 fmt），但足够长
    let val = make_structured_value(1, 0xFF, b"data");
    engine.insert("ns", &i64_key(1), &val).expect("insert");
    flush_and_prime(&engine, "ns", &i64_key(1));
    engine.enable_direct_index("ns", 1024).expect("enable");

    let mut called = 0usize;
    engine
        .scan_direct_foreach("ns", |_, _, _| called += 1)
        .expect("scan");

    assert_eq!(called, 0, "非法 fmt 的记录应被跳过");
}

/// 值长度 ≤ 9（无 payload） → 回调不触发（value_bytes.len() > 9 检查）
#[test]
fn scan_direct_foreach_short_value_skips_callback() {
    let engine = engine_with_ns();
    // 9 字节 value: fmt(1) + key(8)，无 payload → len == 9 不满足 > 9
    let val = make_structured_value(1, FORMAT_V2, b"");
    assert_eq!(val.len(), 9);
    engine.insert("ns", &i64_key(1), &val).expect("insert");
    flush_and_prime(&engine, "ns", &i64_key(1));
    engine.enable_direct_index("ns", 1024).expect("enable");

    let mut called = 0usize;
    engine
        .scan_direct_foreach("ns", |_, _, _| called += 1)
        .expect("scan");

    assert_eq!(called, 0, "长度恰好 9 的 value 不满足 > 9 检查");
}

/// 普通 raw value（如 b"hello"）→ 首字节 'h'=0x68 非 fmt → 回调不触发
#[test]
fn scan_direct_foreach_raw_text_value_skips_callback() {
    let engine = engine_with_ns();
    engine.insert("ns", &i64_key(1), b"hello").expect("insert");
    flush_and_prime(&engine, "ns", &i64_key(1));
    engine.enable_direct_index("ns", 1024).expect("enable");

    let mut called = 0usize;
    engine
        .scan_direct_foreach("ns", |_, _, _| called += 1)
        .expect("scan");

    assert_eq!(called, 0, "raw text value 的首字节不匹配任何 fmt");
}

// ====================================================================
// scan_direct_foreach — VLog 分离路径（process_vlog_insert）
// ====================================================================

/// 大 value（≥ SEPARATION_THRESHOLD=4096）触发 VLog 分离存储 → TAG_VLOG_INSERT
/// process_vlog_insert 从 VLog 读回值后解析 fmt/key/payload
#[test]
fn scan_direct_foreach_vlog_separated_value_delivers_correctly() {
    let engine = engine_with_ns();
    // 构造 >4KB 的 structured value → 触发 VLog 分离
    let payload = vec![0xCDu8; 5000];
    let val = make_structured_value(99, FORMAT_V2, &payload);
    assert!(val.len() > 4096, "value 应触发 VLog 分离");

    engine.insert("ns", &i64_key(99), &val).expect("insert");
    flush_and_prime(&engine, "ns", &i64_key(99));
    engine.enable_direct_index("ns", 1024).expect("enable");

    let mut got_key = 0i64;
    let mut got_fmt = 0u8;
    let mut got_data_len = 0usize;
    engine
        .scan_direct_foreach("ns", |k, f, d| {
            got_key = k;
            got_fmt = f;
            got_data_len = d.len();
        })
        .expect("scan");

    assert_eq!(got_key, 99, "VLog 路径 key 应正确");
    assert_eq!(got_fmt, FORMAT_V2, "VLog 路径 fmt 应正确");
    assert_eq!(got_data_len, 5000, "VLog 路径 payload 长度应一致");
}

// ====================================================================
// scan_raw_direct — pub 包装函数
// ====================================================================

/// scan_raw_direct 返回 Vec<(i64, Vec<u8>)>
#[test]
fn scan_raw_direct_returns_key_payload_pairs() {
    let engine = engine_with_ns();
    let payloads = [("alpha", 10i64), ("beta", 20), ("gamma", 30)];
    for (payload, key) in &payloads {
        let val = make_structured_value(*key, FORMAT_V2, payload.as_bytes());
        engine.insert("ns", &i64_key(*key), &val).expect("insert");
    }
    flush_and_prime(&engine, "ns", &i64_key(10));
    engine.enable_direct_index("ns", 1024).expect("enable");

    let result = engine.scan_raw_direct("ns").expect("scan_raw_direct");
    assert_eq!(result.len(), 3, "应返回 3 条");

    // 验证 key 集合
    let keys: Vec<i64> = result.iter().map(|(k, _)| *k).collect();
    assert!(keys.contains(&10));
    assert!(keys.contains(&20));
    assert!(keys.contains(&30));
}

/// scan_raw_direct 在未启用 DirectIndex 时返回错误
#[test]
fn scan_raw_direct_without_direct_index_errors() {
    let engine = engine_with_ns();
    let result = engine.scan_raw_direct("ns");
    assert!(result.is_err());
}

/// scan_raw_direct 空命名空间返回空 Vec
#[test]
fn scan_raw_direct_empty_namespace_returns_empty_vec() {
    let engine = engine_with_ns();
    engine.enable_direct_index("ns", 1024).expect("enable");
    let result = engine.scan_raw_direct("ns").expect("scan");
    assert!(result.is_empty());
}

// ====================================================================
// scan_direct_foreach — 混合格式与跨命名空间
// ====================================================================

/// 混合 FORMAT_V2 + FORMAT_BINCODE → 两种格式都触发回调
#[test]
fn scan_direct_foreach_mixed_formats_all_delivered() {
    let engine = engine_with_ns();
    let v2_val = make_structured_value(1, FORMAT_V2, b"v2-payload");
    let bc_val = make_structured_value(2, FORMAT_BINCODE, b"bc-payload");
    engine.insert("ns", &i64_key(1), &v2_val).expect("insert 1");
    engine.insert("ns", &i64_key(2), &bc_val).expect("insert 2");
    flush_and_prime(&engine, "ns", &i64_key(1));
    engine.enable_direct_index("ns", 1024).expect("enable");

    let mut results: Vec<(i64, u8)> = Vec::new();
    engine
        .scan_direct_foreach("ns", |k, f, _d| results.push((k, f)))
        .expect("scan");

    assert_eq!(results.len(), 2);
    assert!(results.contains(&(1, FORMAT_V2)));
    assert!(results.contains(&(2, FORMAT_BINCODE)));
}

/// 跨命名空间隔离：ns_a 的 offset 不会在 ns_b 的扫描中触发回调
/// （ns_id 校验分支：ns_id != expected_ns → continue）
#[test]
fn scan_direct_foreach_isolates_namespaces() {
    let engine = PksEngine::open_memory().expect("open");
    engine.create_namespace("ns_a").expect("create a");
    engine.create_namespace("ns_b").expect("create b");

    let val = make_structured_value(1, FORMAT_V2, b"in-a");
    engine.insert("ns_a", &i64_key(1), &val).expect("insert a");
    flush_and_prime(&engine, "ns_a", &i64_key(1));
    engine.enable_direct_index("ns_a", 1024).expect("enable a");
    engine.enable_direct_index("ns_b", 1024).expect("enable b");

    // 扫描 ns_b → 不应有 ns_a 的数据
    let mut called = 0usize;
    engine
        .scan_direct_foreach("ns_b", |_, _, _| called += 1)
        .expect("scan b");

    assert_eq!(called, 0, "ns_b 不应收到 ns_a 的记录");
}

// ====================================================================
// scan_direct_foreach — 删除后扫描
// ====================================================================

/// 删除 key 后扫描：DirectIndex 仍持有旧 offset，
/// 但 mmap 中该 offset 处的记录可能被覆盖或 ns_id 不匹配。
/// 此测试验证删除后扫描不 panic 且行为合理。
#[test]
fn scan_direct_foreach_after_delete_does_not_panic() {
    let engine = engine_with_ns();
    let val1 = make_structured_value(1, FORMAT_V2, b"keep");
    let val2 = make_structured_value(2, FORMAT_V2, b"remove");
    engine.insert("ns", &i64_key(1), &val1).expect("insert 1");
    engine.insert("ns", &i64_key(2), &val2).expect("insert 2");
    flush_and_prime(&engine, "ns", &i64_key(1));
    engine.enable_direct_index("ns", 1024).expect("enable");

    // 删除 key 2
    let removed = engine.remove("ns", &i64_key(2)).expect("remove");
    assert!(removed);
    let _ = engine.flush();

    // 扫描 → 不应 panic
    let mut keys = Vec::new();
    let result = engine.scan_direct_foreach("ns", |k, _, _| keys.push(k));
    assert!(result.is_ok(), "删除后扫描不应报错");
}

// ====================================================================
// scan_direct_foreach — VLog 路径边界（process_vlog_insert 分支补强）
// ====================================================================

/// VLog 分离值首字节为非法 fmt → process_vlog_insert 读回后 fmt 检查失败，不回调
/// 覆盖 L179 条件 false 分支（fmt != FORMAT_BINCODE && != FORMAT_V2）
#[test]
fn scan_direct_foreach_vlog_unknown_format_skips_callback() {
    let engine = engine_with_ns();
    // >4KB value 触发 VLog 分离，首字节 0xFF（非法 fmt）
    let val = vec![0xFFu8; 5000];
    assert!(val.len() > 4096, "value 应触发 VLog 分离");
    engine.insert("ns", &i64_key(1), &val).expect("insert");
    flush_and_prime(&engine, "ns", &i64_key(1));
    engine.enable_direct_index("ns", 1024).expect("enable");

    let mut called = 0usize;
    engine
        .scan_direct_foreach("ns", |_, _, _| called += 1)
        .expect("scan");

    assert_eq!(called, 0, "VLog 值首字节非法 fmt 应跳过回调");
}

/// VLog 分离值读回后长度 ≤ 9（无 payload）→ 不满足 v.len() > 9，不回调
/// 构造 fmt 合法但恰好 9 字节的 value，但需 >4096 触发 VLog 分离。
/// 用 padding 凑足 4097 字节，但首字节合法 fmt，使 v.len() > 9 成立 → 回调触发。
/// 此测试验证 VLog 路径在合法 fmt + 足够长度时正常回调（正向补强）。
#[test]
fn scan_direct_foreach_vlog_valid_format_long_value_delivers() {
    let engine = engine_with_ns();
    // 构造 >4KB 的 structured value（合法 fmt + key + 大 payload）
    let payload = vec![0x7Eu8; 6000];
    let val = make_structured_value(123, FORMAT_BINCODE, &payload);
    assert!(val.len() > 4096, "value 应触发 VLog 分离");
    engine.insert("ns", &i64_key(123), &val).expect("insert");
    flush_and_prime(&engine, "ns", &i64_key(123));
    engine.enable_direct_index("ns", 1024).expect("enable");

    let mut got_key = 0i64;
    let mut got_fmt = 0u8;
    let mut got_len = 0usize;
    engine
        .scan_direct_foreach("ns", |k, f, d| {
            got_key = k;
            got_fmt = f;
            got_len = d.len();
        })
        .expect("scan");

    assert_eq!(got_key, 123, "VLog 合法路径 key 应正确");
    assert_eq!(got_fmt, FORMAT_BINCODE, "VLog 合法路径 fmt 应正确");
    assert_eq!(got_len, 6000, "VLog 合法路径 payload 长度应一致");
}

/// 多条 VLog 分离值混合内联值 → 两种存储路径都触发回调
#[test]
fn scan_direct_foreach_mixed_inline_and_vlog_all_delivered() {
    let engine = engine_with_ns();
    // 内联小值
    let small = make_structured_value(1, FORMAT_V2, b"inline");
    engine
        .insert("ns", &i64_key(1), &small)
        .expect("insert small");
    // VLog 分离大值
    let big_payload = vec![0x5Au8; 5000];
    let big = make_structured_value(2, FORMAT_V2, &big_payload);
    engine.insert("ns", &i64_key(2), &big).expect("insert big");
    flush_and_prime(&engine, "ns", &i64_key(1));
    engine.enable_direct_index("ns", 1024).expect("enable");

    let mut results: Vec<(i64, usize)> = Vec::new();
    engine
        .scan_direct_foreach("ns", |k, _f, d| results.push((k, d.len())))
        .expect("scan");

    assert_eq!(results.len(), 2, "内联+VLog 各 1 条");
    // 内联值
    assert!(results.contains(&(1, 6)), "内联 key=1 payload=6");
    // VLog 值
    assert!(results.contains(&(2, 5000)), "VLog key=2 payload=5000");
}

/// scan_raw_direct 包装函数 + VLog 分离值 → 返回正确 (key, payload)
#[test]
fn scan_raw_direct_with_vlog_separated_value() {
    let engine = engine_with_ns();
    let payload = vec![0x3Du8; 4500];
    let val = make_structured_value(55, FORMAT_V2, &payload);
    engine.insert("ns", &i64_key(55), &val).expect("insert");
    flush_and_prime(&engine, "ns", &i64_key(55));
    engine.enable_direct_index("ns", 1024).expect("enable");

    let result = engine.scan_raw_direct("ns").expect("scan_raw_direct");
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].0, 55, "key 应为 55");
    assert_eq!(result[0].1.len(), 4500, "payload 长度应一致");
}
