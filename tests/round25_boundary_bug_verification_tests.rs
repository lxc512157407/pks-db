//! ROUND-17 边界/异常值探针 — 找出真实 bug（非 happy-path 覆盖）
//!
//! 每个测试断言「正确契约行为」。失败即候选 bug，再分类：
//!   - 源码 bug → 修源码（铁律 9）
//!   - 测试断言错误 → 修测试
//!   - 预期行为 → 校正断言
//!
//! 覆盖模块：net_guard(SSRF)、audit_log(环形缓冲)、text_dedup、filter、
//! validate、value_compress、zone_map。

use pks_db::net_guard::validate_safe_url;
use pks_db::protocol::audit_log::{AuditEntry, AuditLogBuffer};
use pks_db::protocol::filter::{FilterOp, parse_filter};
use pks_db::protocol::operation::DsqpOperation;
use pks_db::protocol::request::DsqpRequest;
use pks_db::protocol::types::{AggregateField, AggregateFunction, AggregateSpec, Pagination};
use pks_db::protocol::validate::{ABSOLUTE_MAX_LIMIT, validate_request, validate_request_default};
use pks_db::storage::columnar_store::ColumnValue;
use pks_db::storage::text_dedup::{OphConfig, OphSketch, extract_shingles};
use pks_db::storage::value_compress::{compress, decompress};
use pks_db::storage::zone_map::ZoneMap;
use serde_json::{Value, json};

fn entry(table: &str) -> AuditEntry {
    AuditEntry {
        timestamp: "t".into(),
        agent_id: "a".into(),
        operation: "op".into(),
        table: table.into(),
        filters: Value::Null,
        result: "ok".into(),
        rows_affected: 1,
        trace_id: None,
        ip: None,
    }
}

// ============================================================================
// net_guard SSRF — 安全关键，优先找「不安全 URL 被接受」的真实绕过
// ============================================================================

/// IPv4 映射的 IPv6 地址，用十六进制冒号形式书写（而非点分十进制），
/// 可绕过当前仅检测点分后缀的 is_ipv4_mapped_unsafe。
/// ::ffff:7f00:1 即 ::ffff:127.0.0.1 = localhost，必须被拒绝。
#[test]
fn ssrf_rejects_ipv4_mapped_ipv6_in_hex_colon_form() {
    // localhost (127.0.0.1) 的 IPv4-mapped IPv6 十六进制冒号形式
    assert!(
        validate_safe_url("http://[::ffff:7f00:1]").is_err(),
        "http://[::ffff:7f00:1] 是 ::ffff:127.0.0.1 (localhost)，必须拒绝"
    );
}

/// ::ffff:c0a8:0101 = ::ffff:192.168.1.1（私有段），同样应被拒绝。
#[test]
fn ssrf_rejects_ipv4_mapped_private_in_hex_colon_form() {
    assert!(
        validate_safe_url("http://[::ffff:c0a8:0101]").is_err(),
        "http://[::ffff:c0a8:0101] 是 ::ffff:192.168.1.1 (私有段)，必须拒绝"
    );
}

/// ::ffff:a9fe:a9fe = ::ffff:169.254.169.254（云元数据），必须拒绝。
#[test]
fn ssrf_rejects_ipv4_mapped_cloud_metadata_in_hex_colon_form() {
    assert!(
        validate_safe_url("http://[::ffff:a9fe:a9fe]").is_err(),
        "http://[::ffff:a9fe:a9fe] 是云元数据 169.254.169.254，必须拒绝"
    );
}

/// 控制组：点分十进制形式的 IPv4-mapped IPv6 必须仍被正确拦截（已有逻辑）。
#[test]
fn ssrf_control_dotted_ipv4_mapped_still_rejected() {
    assert!(validate_safe_url("http://[::ffff:127.0.0.1]").is_err());
    assert!(validate_safe_url("http://[::ffff:192.168.1.1]").is_err());
}

/// 控制组：安全地址必须通过，避免修复后引入误杀。
#[test]
fn ssrf_control_safe_hosts_accepted() {
    assert!(validate_safe_url("http://8.8.8.8").is_ok());
    assert!(validate_safe_url("http://example.com").is_ok());
}

/// RFC 3986：scheme 大小写不敏感。文档声称「支持大小写混合」，
/// 但当前仅精确匹配 http/https/HTTP/HTTPS 四种，导致 HtTpS:// 等被误拒。
#[test]
fn ssrf_accepts_mixedcase_scheme_to_safe_host() {
    // 安全主机 + 大写/混合大小写 scheme，应被接受（RFC 合法）
    assert!(
        validate_safe_url("HTTPS://api.openai.com").is_ok(),
        "HTTPS:// 大写 scheme 指向安全主机应被接受（RFC 3986 scheme 大小写不敏感）"
    );
}

// ============================================================================
// audit_log 环形缓冲 — 边界容量
// ============================================================================

/// capacity=0 时 push 不应 panic（防御性：零容量应是无副作用 no-op）。
/// 当前实现走 else 分支：entries[0] 越界 + % 0 除零 panic。
#[test]
fn audit_log_capacity_zero_push_is_noop_not_panic() {
    let mut buf = AuditLogBuffer {
        entries: Vec::new(),
        capacity: 0,
        head: 0,
        len: 0,
    };
    // 不应 panic；零容量下 push 为 no-op
    buf.push(entry("x"));
    assert_eq!(buf.len(), 0, "capacity=0 时 push 应为 no-op，len 保持 0");
    assert!(buf.recent(10).is_empty(), "capacity=0 时 recent 应为空");
}

/// capacity=1 的环形：push 两条后只保留最新一条。
#[test]
fn audit_log_capacity_one_keeps_latest_only() {
    let mut buf = AuditLogBuffer {
        entries: Vec::new(),
        capacity: 1,
        head: 0,
        len: 0,
    };
    buf.push(entry("first"));
    buf.push(entry("second"));
    assert_eq!(buf.len(), 1, "capacity=1 最多保留 1 条");
    let r = buf.recent(10);
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].table, "second", "应保留最新一条");
}

/// recent(0) 应返回空，不应 panic。
#[test]
fn audit_log_recent_limit_zero_is_empty() {
    let mut buf = AuditLogBuffer {
        entries: Vec::new(),
        capacity: 4,
        head: 0,
        len: 0,
    };
    buf.push(entry("a"));
    buf.push(entry("b"));
    assert!(buf.recent(0).is_empty(), "recent(0) 应返回空");
}

/// filter_by_table(table, 0) 应返回空（truncate(0)）。
#[test]
fn audit_log_filter_by_table_limit_zero_is_empty() {
    let mut buf = AuditLogBuffer {
        entries: Vec::new(),
        capacity: 4,
        head: 0,
        len: 0,
    };
    buf.push(entry("t"));
    assert!(
        buf.filter_by_table("t", 0).is_empty(),
        "filter_by_table(_, 0) 应返回空"
    );
}

/// 容量满后再多写：recent 顺序应为最新→最旧，且数量不超过容量。
#[test]
fn audit_log_full_ring_recent_order() {
    let mut buf = AuditLogBuffer {
        entries: Vec::new(),
        capacity: 3,
        head: 0,
        len: 0,
    };
    for i in 0..6 {
        buf.push(entry(&format!("t{i}")));
    }
    assert_eq!(buf.len(), 3);
    let r = buf.recent(10);
    assert_eq!(
        r.iter().map(|e| e.table.as_str()).collect::<Vec<_>>(),
        vec!["t5", "t4", "t3"],
        "环形满后 recent 应为最新→最旧，仅保留最后 3 条"
    );
}

// ============================================================================
// text_dedup — shingle / sketch 边界
// ============================================================================

#[test]
fn text_dedup_extract_shingles_basic() {
    assert_eq!(extract_shingles("abcd", 2), vec!["ab", "bc", "cd"]);
    assert_eq!(extract_shingles("abc", 3), vec!["abc"]);
}

/// 文本短于 shingle_size：返回整段（当前契约）。
#[test]
fn text_dedup_extract_shingles_text_shorter_than_n() {
    assert_eq!(extract_shingles("ab", 5), vec!["ab"]);
    assert_eq!(extract_shingles("", 3), vec![""]);
}

/// num_bins=0 不应 panic（from_text 已显式保护）。
#[test]
fn text_dedup_from_text_zero_bins_no_panic() {
    let cfg = OphConfig {
        num_bins: 0,
        shingle_size: 3,
        threshold: 0.8,
    };
    let sketch = OphSketch::from_text("hello world", &cfg, 1);
    assert!(sketch.bins.is_empty(), "num_bins=0 生成空 sketch");
}

/// 两个空文本 sketch 的 Jaccard 不变量。
///
/// 注意：`extract_shingles("", n)` 的设计契约是返回 `[""]`（单个空 shingle，
/// 由 bughunt_extract_shingles_empty_text / extract_shingles_empty 锁定），
/// 故 from_text("") 产生 1 个 bin 的非空 sketch，两个空文本 → 恒等 → sim = 1.0。
/// 这是「两个空文档内容相同」的合理判定，不是 bug。
/// 此处仅断言结果有限且落在 [0,1]（健壮性不变量），不强行规定 0.0。
#[test]
fn text_dedup_jaccard_two_empty_text_sketches_is_finite_in_range() {
    let cfg = OphConfig::default();
    let a = OphSketch::from_text("", &cfg, 1);
    let b = OphSketch::from_text("", &cfg, 2);
    let sim = a.jaccard_similarity(&b);
    assert!(sim.is_finite(), "Jaccard 必须有限，实际 {sim}");
    assert!(
        (0.0..=1.0).contains(&sim),
        "Jaccard 必须落在 [0,1]，实际 {sim}"
    );
    // 两个空文本 sketch 由相同空 shingle 生成 → 恒等 → sim = 1.0（设计契约）
    assert!(
        (sim - 1.0).abs() < f64::EPSILON,
        "两个空文本 sketch 应恒等（sim=1.0），实际 {sim}"
    );
}

/// 对照：两个「真·空 sketch」（OphSketch::new，无任何 shingle）的 Jaccard 应为 0.0。
#[test]
fn text_dedup_jaccard_two_truly_empty_sketches_is_zero() {
    let a = OphSketch::new(128, 1);
    let b = OphSketch::new(128, 2);
    let sim = a.jaccard_similarity(&b);
    assert!(
        sim == 0.0,
        "两个全 MAX 的真·空 sketch 相似度应为 0.0，实际 {sim}"
    );
}

/// 不同 bin 数的 sketch 相似度必须为 0.0，不应越界。
#[test]
fn text_dedup_jaccard_mismatched_bin_count_is_zero() {
    let a = OphSketch::new(64, 1);
    let b = OphSketch::new(128, 2);
    assert_eq!(a.jaccard_similarity(&b), 0.0);
}

// ============================================================================
// filter parse_filter — 算子边界与降级
// ============================================================================

/// $between 元素数 ≠ 2 → 降级 Eq(Null)。
#[test]
fn filter_between_single_element_degrades_to_eq_null() {
    let op = parse_filter("x", &json!({"$between": [1.0]}));
    assert!(
        matches!(op, FilterOp::Eq(Value::Null)),
        "单元素 $between 应降级"
    );
}

/// $between 含非数字 → 降级 Eq(Null)。
#[test]
fn filter_between_non_numeric_degrades_to_eq_null() {
    let op = parse_filter("x", &json!({"$between": ["a", "b"]}));
    assert!(matches!(op, FilterOp::Eq(Value::Null)));
}

/// $between 反向区间（lo>hi）：当前直接构造 Between(10,5)，不规范化。
/// 此处记录当前行为（非 panic、非降级），不强行判定为 bug。
#[test]
fn filter_between_reversed_bounds_current_behavior() {
    let op = parse_filter("x", &json!({"$between": [10.0, 5.0]}));
    match op {
        FilterOp::Between(lo, hi) => {
            assert_eq!(lo, 10.0);
            assert_eq!(hi, 5.0);
        }
        other => panic!("期望 Between(10,5)，实际 {other:?}"),
    }
}

/// $size 浮点数 → as_u64 失败 → Size(0)。
#[test]
fn filter_size_float_falls_back_to_zero() {
    let op = parse_filter("x", &json!({"$size": 2.5}));
    match op {
        FilterOp::Size(n) => assert_eq!(n, 0),
        other => panic!("期望 Size(0)，实际 {other:?}"),
    }
}

/// $is_null 非布尔值 → unwrap_or(true) → IsNull(true)（当前降级契约）。
#[test]
fn filter_is_null_non_bool_defaults_true() {
    let op = parse_filter("x", &json!({"$is_null": "notbool"}));
    assert!(matches!(op, FilterOp::IsNull(true)));
}

/// 深度嵌套超过 MAX_FILTER_DEPTH(32) → 降级 Eq(Null)，不应栈溢出。
#[test]
fn filter_deep_nesting_degrades_without_stack_overflow() {
    // 构造 50 层嵌套 {"$and": [{"$and": [ ... ]}]}
    let mut inner = json!({"leaf": 1});
    for _ in 0..50 {
        inner = json!({"$and": [inner]});
    }
    // 不应 panic / 栈溢出；深度超限降级为 Eq(Null)
    let op = parse_filter("root", &inner);
    // 只要返回某个 FilterOp 且不爆栈即通过；降级路径会注入 Eq(Null)
    let _ = op;
}

// ============================================================================
// validate_request — 分页 / 大小 / 路径遍历边界
// ============================================================================

fn select_req() -> DsqpRequest {
    let mut r = DsqpRequest::default();
    r.operation = DsqpOperation::Select;
    r.table = "t".into();
    r
}

#[test]
fn validate_rejects_limit_zero() {
    let mut r = select_req();
    r.pagination = Some(Pagination {
        limit: 0,
        offset: 0,
    });
    assert!(validate_request_default(&r).is_err(), "limit=0 必须拒绝");
}

#[test]
fn validate_rejects_limit_above_absolute_max() {
    let mut r = select_req();
    r.pagination = Some(Pagination {
        limit: ABSOLUTE_MAX_LIMIT + 1,
        offset: 0,
    });
    assert!(validate_request_default(&r).is_err(), "超绝对上限必须拒绝");
}

/// offset 超绝对上限必须拒绝（M24 修复路径）。
#[test]
fn validate_rejects_offset_above_absolute_max() {
    let mut r = select_req();
    r.pagination = Some(Pagination {
        limit: 10,
        offset: ABSOLUTE_MAX_LIMIT + 1,
    });
    assert!(
        validate_request_default(&r).is_err(),
        "offset 超绝对上限必须拒绝"
    );
}

/// 调用方传入 max_limit=u64::MAX 也应被绝对上限兜底截断。
#[test]
fn validate_max_limit_saturated_by_absolute_max() {
    let mut r = select_req();
    r.pagination = Some(Pagination {
        limit: 5_000_000, // > ABSOLUTE_MAX_LIMIT(1_000_000)
        offset: 0,
    });
    // 即便 max_limit=u64::MAX，effective_limit 仍为 ABSOLUTE_MAX_LIMIT → 拒绝
    assert!(validate_request(&r, u64::MAX).is_err());
}

/// Aggregate 操作必须带 aggregate spec。
#[test]
fn validate_aggregate_requires_spec() {
    let mut r = select_req();
    r.operation = DsqpOperation::Aggregate;
    r.aggregate = None;
    assert!(validate_request_default(&r).is_err());
}

/// Aggregate 带合法 spec 应通过。
#[test]
fn validate_aggregate_with_spec_passes() {
    let mut r = select_req();
    r.operation = DsqpOperation::Aggregate;
    r.aggregate = Some(AggregateSpec {
        aggregates: vec![AggregateField {
            function: AggregateFunction::Count,
            field: None,
            alias: None,
        }],
        group_by: vec![],
        having: Default::default(),
    });
    assert!(validate_request_default(&r).is_ok());
}

/// backup_path 路径遍历（..）必须拒绝。
#[test]
fn validate_backup_path_rejects_traversal() {
    let mut r = select_req();
    r.operation = DsqpOperation::Backup;
    r.table = String::new(); // Backup 不需要 table
    r.backup_path = Some("../../etc/passwd".into());
    assert!(validate_request_default(&r).is_err());
}

/// backup_path 含 null 字节必须拒绝。
#[test]
fn validate_backup_path_rejects_null_byte() {
    let mut r = select_req();
    r.operation = DsqpOperation::Backup;
    r.table = String::new();
    r.backup_path = Some("safe\0evil".into());
    assert!(validate_request_default(&r).is_err());
}

// ============================================================================
// value_compress — 往返不变量（含魔字节前缀歧义消除）
// ============================================================================

#[test]
fn value_compress_roundtrip_empty() {
    let data = b"";
    let c = compress(data);
    let d = decompress(&c).expect("empty 往返");
    assert_eq!(d, data);
}

#[test]
fn value_compress_roundtrip_magic_prefixed() {
    // 原始数据以 0xFF 开头：必须强制走压缩路径消除歧义
    let data = [0xFFu8, 0x00, 0x01, 0x02, 0xFF, 0xFF];
    let c = compress(&data);
    let d = decompress(&c).expect("魔字节前缀往返");
    assert_eq!(d, data);
}

#[test]
fn value_compress_roundtrip_large_incompressible() {
    // 高熵数据：压缩比可能不划算，但不以 0xFF 开头 → 透传；往返必须成立
    let data: Vec<u8> = (0..2000).map(|i| (i * 31 + 7) as u8).collect();
    let c = compress(&data);
    let d = decompress(&c).expect("大块高熵往返");
    assert_eq!(d, data);
}

// ============================================================================
// zone_map — NaN / Inf / 混合类型（BUG-13 修复路径回归）
// ============================================================================

#[test]
fn zone_map_may_contain_nan_value_is_conservative_true() {
    let zm = ZoneMap {
        min: ColumnValue::Float64(0.0),
        max: ColumnValue::Float64(10.0),
        null_count: 0,
        distinct_count: 0,
    };
    // NaN 查询必须保守返回 true（假阴性是严重错误）
    assert!(zm.may_contain(&ColumnValue::Float64(f64::NAN)));
}

#[test]
fn zone_map_overlaps_range_nan_boundary_is_conservative_true() {
    let zm = ZoneMap {
        min: ColumnValue::Float64(0.0),
        max: ColumnValue::Float64(10.0),
        null_count: 0,
        distinct_count: 0,
    };
    assert!(zm.overlaps_range(&ColumnValue::Float64(f64::NAN), &ColumnValue::Float64(5.0)));
}

#[test]
fn zone_map_may_contain_mixed_types_conservative_true() {
    let zm = ZoneMap {
        min: ColumnValue::Float64(0.0),
        max: ColumnValue::Float64(10.0),
        null_count: 0,
        distinct_count: 0,
    };
    // 字符串值与数值区间：as_f64 链失败 → 保守 true
    assert!(zm.may_contain(&ColumnValue::String("hello".into())));
}

// ============================================================================
// ROUND-25 SSRF 修复完整性：更多 IPv4-in-IPv6 变体必须全部被拦截
// （验证 ipv6_embedded_ipv4 不仅覆盖压缩形式，还覆盖 compatible / 全写形式）
// ============================================================================

/// IPv4-compatible 形式 ::7f00:1（=127.0.0.1）必须被拒绝。
#[test]
fn ssrf_rejects_ipv4_compatible_hex_colon_form() {
    assert!(
        validate_safe_url("http://[::7f00:1]").is_err(),
        "http://[::7f00:1] 是 IPv4-compatible 127.0.0.1，必须拒绝"
    );
}

/// 全写 8 段形式 0:0:0:0:0:ffff:7f00:1（=127.0.0.1）必须被拒绝。
#[test]
fn ssrf_rejects_full_form_ipv4_mapped() {
    assert!(
        validate_safe_url("http://[0:0:0:0:0:ffff:7f00:1]").is_err(),
        "http://[0:0:0:0:0:ffff:7f00:1] 是全写形式的 ::ffff:127.0.0.1，必须拒绝"
    );
}

/// ::ffff:0:0 = 0.0.0.0（本网络/未指定），必须拒绝。
#[test]
fn ssrf_rejects_ipv4_mapped_unspecified() {
    assert!(
        validate_safe_url("http://[::ffff:0:0]").is_err(),
        "http://[::ffff:0:0] 是 ::ffff:0.0.0.0（本网络段），必须拒绝"
    );
}

/// 修复后合法公网 IPv6 必须仍被接受（不误杀）。
#[test]
fn ssrf_allows_public_ipv6_after_fix() {
    assert!(
        validate_safe_url("http://[2606:4700:4700::1111]").is_ok(),
        "Cloudflare 公网 IPv6 不应被误杀"
    );
    assert!(
        validate_safe_url("http://[2001:4860:4860::8888]").is_ok(),
        "Google 公网 IPv6 不应被误杀"
    );
}

// ============================================================================
// ROUND-25 SSRF 探针：边界主机形式（点尾/多段）是否绕过点分四段检查
// ============================================================================

/// 点尾 IPv4 "127.0.0.1."：split('.') 得 5 段 → check_ipv4 返回 None，
/// is_numeric_ip_representation 也不命中（要求恰好 4 段）。
/// 若被接受，则点尾形式可绕过 SSRF（多数解析器视 "127.0.0.1." 等价 "127.0.0.1"）。
#[test]
fn ssrf_edge_trailing_dot_ipv4_must_be_rejected() {
    let res = validate_safe_url("http://127.0.0.1.");
    // 揭示性断言：点尾 localhost 必须被拒绝（无论经何种分支）
    assert!(
        res.is_err(),
        "http://127.0.0.1. (点尾) 等价 127.0.0.1，SSRF 防护必须拒绝，实际: {:?}",
        res
    );
}

/// 点尾云元数据 "169.254.169.254." 必须被拒绝（最高危 SSRF 变体）。
#[test]
fn ssrf_edge_trailing_dot_cloud_metadata_must_be_rejected() {
    assert!(
        validate_safe_url("http://169.254.169.254.").is_err(),
        "http://169.254.169.254. (点尾) 等价云元数据 169.254.169.254，必须拒绝"
    );
}

/// 控制组：合法 FQDN 带点尾 "example.com." 仍应被接受（点尾是合法根标记）。
#[test]
fn ssrf_edge_trailing_dot_safe_domain_still_accepted() {
    assert!(
        validate_safe_url("http://example.com.").is_ok(),
        "example.com. (合法 FQDN 点尾) 不应被误杀"
    );
}
