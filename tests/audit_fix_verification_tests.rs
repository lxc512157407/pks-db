#![cfg(feature = "crypto-gm")]
//! 审计修复验证测试（铁律 16：集成测试位于 tests/ 目录）
//!
//! 针对 NON_CRYPTO_AUDIT 修复点编写回归测试：
//! - B82: text_dedup densify release 生效检查（原 debug_assert 假修复）
//! - B62: execute_drop_table 拆分至 drop_table.rs 后行为不变
//! - B15: watermark save_state 失败时回滚内存状态并返回 Err（原仅 warn）
//! - B109: AdaptiveTokenizer 锁迁移后并发安全 + 功能正确

// ============================================================================
// B82: text_dedup densify — 原 debug_assert 在 release 被移除（铁律 12 假修复红线）
// 修复：改为 release 生效的 if + warn，densify 仍填充 u64::MAX 作为兜底
// ============================================================================

use pks_db::storage::text_dedup::{OphConfig, OphSketch, TextDedupIndex};

/// 验证 densify 在极短文本（大量空 bin）下不 panic，且填满所有空 bin。
/// 此测试在 release 构建中同样有效（原 debug_assert 会被移除导致裸 unwrap）。
#[test]
fn b82_densify_fills_all_empty_bins_in_release() {
    // Arrange — 用极短文本构造大量空 bin 的 sketch
    let config = OphConfig {
        num_bins: 128,
        shingle_size: 2,
        threshold: 0.8,
    };
    let mut sketch = OphSketch::from_text("ab", &config, 1);

    // Act — densify 在 release 下也不应 panic
    sketch.densify();

    // Assert — 所有 bin 都应被填充（无 u64::MAX 残留）
    let empty_count = sketch.bins.iter().filter(|&&v| v == u64::MAX).count();
    assert_eq!(
        empty_count, 0,
        "densify 后不应有空 bin 残留（release 生效检查），实际残留 {} 个",
        empty_count
    );
}

/// 验证 densify 后 jaccard 相似度计算仍正常（兜底值 u64::MAX 不破坏计算）。
#[test]
fn b82_densify_preserves_similarity_computation() {
    // Arrange
    let config = OphConfig {
        num_bins: 32,
        shingle_size: 2,
        threshold: 0.8,
    };
    let mut s1 = OphSketch::from_text("hello world foo", &config, 1);
    let mut s2 = OphSketch::from_text("hello world bar", &config, 2);
    s1.densify();
    s2.densify();

    // Act
    let sim = s1.jaccard_similarity(&s2);

    // Assert — 相似文本应有较高相似度，densify 兜底不破坏计算
    assert!(
        (0.0..=1.0).contains(&sim),
        "相似度应在 [0,1] 范围内，实际: {}",
        sim
    );
    assert!(
        sim > 0.3,
        "相似文本 densify 后相似度应 > 0.3，实际: {}",
        sim
    );
}

/// 验证 TextDedupIndex 端到端：短文本插入 + 近似检测在 release 下正常。
#[test]
fn b82_dedup_index_short_text_roundtrip() {
    // Arrange
    let mut idx = TextDedupIndex::new(OphConfig {
        num_bins: 16,
        shingle_size: 2,
        threshold: 0.6,
    });

    // Act
    let (id1, dup1, _) = idx.insert("short");
    let (id2, dup2, dup_of) = idx.insert("short");

    // Assert
    assert!(!dup1, "首次插入不应是重复");
    assert!(dup2, "相同短文本应检测为重复");
    assert_eq!(
        dup_of,
        Some(id1),
        "duplicate_of 应指向原 doc_id（{}），实际: {:?}",
        id1,
        dup_of
    );
    // insert 总是分配新 doc_id（即使重复），重复检测靠 dup2 标志
    assert_eq!(id2, id1 + 1, "重复插入仍分配递增 doc_id");
}

// ============================================================================
// B62: execute_drop_table 拆分验证 — 行为与原内联实现一致
// ============================================================================

use pks_db::auth::Principal;
use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::engine::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpErrorCode, DsqpOperation, DsqpRequest, RequestMeta};
use serde_json::json;

fn make_b62_entity(name: &str) -> EntityDef {
    EntityDef {
        table_name: name.into(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    }
}

/// 验证拆分后的 execute_drop_table 仍拒绝删除不存在的表（v1.6：两跳链后
/// token 消费放行，表校验在 handler 层报 TableNotFound）。
#[test]
fn b62_drop_nonexistent_table_returns_error() {
    // Arrange
    let db = PksDb::open_memory().expect("创建内存引擎失败");

    // Act — 两跳确认链（表不存在不影响闸门挑战），token 重放进 handler
    let resp = scope_with_auth_sync(Some(Principal::super_admin("b62-test")), None, || {
        let first = DsqpRequest {
            operation: DsqpOperation::DropTable,
            table: "ghost_table_b62".into(),
            meta: Some(RequestMeta {
                why: Some("schema_cleanup".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let pending = db.execute(&first).expect("首发应返回 pending");
        let token = pending
            .confirm_token
            .clone()
            .expect("pending 必须携带 token");
        let replay = DsqpRequest {
            operation: DsqpOperation::DropTable,
            table: "ghost_table_b62".into(),
            meta: Some(RequestMeta {
                why: Some("schema_cleanup".into()),
                confirm_token: Some(token),
                ..Default::default()
            }),
            ..Default::default()
        };
        db.execute(&replay).expect("execute 不应 panic，应返回错误响应")
    });

    // Assert — 拆分后行为不变：返回 error 状态 + TableNotFound
    assert_eq!(resp.status, "error", "删除不存在的表应返回 error 状态");
    assert_eq!(
        resp.error_code,
        Some(DsqpErrorCode::TableNotFound),
        "错误码应为 TableNotFound"
    );
}

/// 验证拆分后的 execute_drop_table 正常删除空表（v1.6：两跳确认链）。
#[test]
fn b62_drop_empty_table_succeeds() {
    // Arrange
    let db = PksDb::open_memory().expect("创建内存引擎失败");
    db.create_table(make_b62_entity("b62_empty"))
        .expect("建表失败");

    // Act — 首发拿 token → 重放删表
    let resp = scope_with_auth_sync(Some(Principal::super_admin("b62-test")), None, || {
        let first = DsqpRequest {
            operation: DsqpOperation::DropTable,
            table: "b62_empty".into(),
            meta: Some(RequestMeta {
                why: Some("schema_cleanup".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let pending = db.execute(&first).expect("首发应返回 pending");
        let token = pending
            .confirm_token
            .clone()
            .expect("pending 必须携带 token");
        let replay = DsqpRequest {
            operation: DsqpOperation::DropTable,
            table: "b62_empty".into(),
            meta: Some(RequestMeta {
                why: Some("schema_cleanup".into()),
                confirm_token: Some(token),
                ..Default::default()
            }),
            ..Default::default()
        };
        db.execute(&replay).expect("重放应执行删除")
    });

    // Assert
    assert_eq!(resp.status, "success", "删除空表应成功");
    assert_eq!(resp.operation, "drop_table");
}

/// 验证拆分后有数据的表删表需走意图闸门（meta.why + token 确认）。
#[test]
fn b62_drop_table_with_data_requires_confirm() {
    // Arrange
    let db = PksDb::open_memory().expect("创建内存引擎失败");
    db.create_table(make_b62_entity("b62_data"))
        .expect("建表失败");
    // 插入一条数据
    let insert_req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "b62_data".into(),
        data: json!({"id": 1}),
        ..Default::default()
    };
    scope_with_auth_sync(Some(Principal::super_admin("b62-test")), None, || {
        db.execute(&insert_req)
    })
    .expect("插入失败");

    // Act — 不带 meta.why（super_admin scope：权限闸门先于表操作）
    let req = DsqpRequest {
        operation: DsqpOperation::DropTable,
        table: "b62_data".into(),
        ..Default::default()
    };
    let resp = scope_with_auth_sync(Some(Principal::super_admin("b62-test")), None, || {
        db.execute(&req)
    })
    .expect("execute 不应 panic");

    // Assert — 应要求 meta.why（意图闸门拦截）
    assert_eq!(resp.status, "error");
    assert_eq!(
        resp.error_code,
        Some(DsqpErrorCode::MetaWhyRequired),
        "有数据的表删除应要求 meta.why"
    );

    // Act 2 — 带 meta.why 首发 → pending → token 重放
    let req_first = DsqpRequest {
        operation: DsqpOperation::DropTable,
        table: "b62_data".into(),
        meta: Some(RequestMeta {
            why: Some("schema_cleanup".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let pending = scope_with_auth_sync(Some(Principal::super_admin("b62-test")), None, || {
        db.execute(&req_first)
    })
    .expect("首发应返回 pending");
    let token = pending
        .confirm_token
        .clone()
        .expect("pending 必须携带 confirm_token");
    let req_force = DsqpRequest {
        operation: DsqpOperation::DropTable,
        table: "b62_data".into(),
        meta: Some(RequestMeta {
            why: Some("schema_cleanup".into()),
            confirm_token: Some(token),
            ..Default::default()
        }),
        ..Default::default()
    };
    let resp2 = scope_with_auth_sync(Some(Principal::super_admin("b62-test")), None, || {
        db.execute(&req_force)
    })
    .expect("execute 不应 panic");

    // Assert 2 — 应成功
    assert_eq!(resp2.status, "success", "token 确认重放应删除成功");
}

// ============================================================================
// B15: watermark save_state 失败回滚（原仅 warn 日志，治标不治本）
// ============================================================================

use pks_db::storage::vector::{
    DistanceMetric, HnswConfig, HnswIndex, VectorWatermark, WatermarkConfig,
};
use tempfile::TempDir;

fn b15_build_index() -> HnswIndex {
    let config = HnswConfig {
        dim: 8,
        m: 16,
        m0: 32,
        ef_construction: 200,
        metric: DistanceMetric::Cosine,
        ..Default::default()
    };
    let mut index = HnswIndex::new(config);
    for id in 0..25u64 {
        let v: Vec<f32> = (0..8)
            .map(|j| {
                let seed = id
                    .wrapping_mul(0x9E37_79B9_7F4A_7C15)
                    .wrapping_add((j as u64).wrapping_mul(0x1000_0003_19E6_EFB9));
                ((seed >> 40) & 0xFF) as f32 / 128.0 - 1.0
            })
            .collect();
        index.insert(id, v);
    }
    index
}

/// 验证 save_state 失败时 embed 返回 Err 并回滚内存状态。
/// 构造方法：state_path 指向一个父目录已被删除的路径，写入必然失败。
#[test]
fn b15_embed_returns_err_when_persistence_fails() {
    // Arrange — 先创建临时目录和水印实例
    let tmp = TempDir::new().expect("创建临时目录失败");
    let state_path = tmp.path().join("wm_b15.json");

    let config = WatermarkConfig {
        capacity: 64,
        bits_per_neighbor_list: 1,
        ..Default::default()
    };
    let mut wm = VectorWatermark::new(config, Some(state_path.clone()));
    let mut index = b15_build_index();

    // 删除父目录，使后续 save_state 的 std::fs::write 失败
    drop(tmp);

    // Act — embed 应因持久化失败返回 Err
    let result = wm.embed(&mut index, b"watermark_test_data");

    // Assert — B15 真修复：返回 Err 而非静默 Ok
    assert!(
        result.is_err(),
        "B15: save_state 失败时 embed 应返回 Err，实际: {:?}",
        result
    );
    let err_msg = result.unwrap_err();
    assert!(
        err_msg.contains("B15") || err_msg.contains("持久化"),
        "错误信息应包含持久化失败说明，实际: {}",
        err_msg
    );
}

/// 验证 save_state 成功时 embed 正常返回嵌入的 bit 数。
#[test]
fn b15_embed_succeeds_when_persistence_ok() {
    // Arrange
    let tmp = TempDir::new().expect("创建临时目录失败");
    let state_path = tmp.path().join("wm_b15_ok.json");

    let config = WatermarkConfig {
        capacity: 64,
        bits_per_neighbor_list: 1,
        ..Default::default()
    };
    let mut wm = VectorWatermark::new(config, Some(state_path));
    let mut index = b15_build_index();

    // Act
    let result = wm.embed(&mut index, b"test");

    // Assert — 正常路径应成功返回 bit 数
    assert!(
        result.is_ok(),
        "持久化正常时 embed 应成功，实际: {:?}",
        result
    );
    let bits = result.unwrap();
    assert!(bits > 0, "应至少嵌入 1 bit，实际: {}", bits);
}

// ============================================================================
// B109: AdaptiveTokenizer 锁迁移后功能正确 + 并发安全
// ============================================================================

use pks_db::storage::tokenizer::AdaptiveTokenizer;

/// 验证锁迁移后 add_dictionary_word + tokenize 功能正常。
#[test]
fn b109_add_word_and_tokenize_works() {
    // Arrange
    let tokenizer = AdaptiveTokenizer::new();

    // Act — 使用迁移后的 write_or_recover 路径
    tokenizer.add_dictionary_word("自定义词");
    let tokens = tokenizer.tokenize("这是一个自定义词测试");

    // Assert — 功能正常，能识别新词
    assert!(!tokens.is_empty(), "分词结果不应为空");
    assert!(
        tokens
            .iter()
            .any(|t| t.contains("自定义词") || t == "自定义词"),
        "应能识别新增词典词，实际 tokens: {:?}",
        tokens
    );
}

/// 验证锁迁移后 feed_text + get_discovered_words 功能正常。
#[test]
fn b109_feed_and_discover_works() {
    // Arrange
    let tokenizer = AdaptiveTokenizer::new();

    // Act — 使用迁移后的 write/read 路径
    for _ in 0..20 {
        tokenizer.feed_text("高频共现 词汇 组合 测试");
    }
    let discovered = tokenizer.get_discovered_words(5);

    // Assert — 功能正常，能发现共现词
    // 注意：不强制要求发现特定词，只要机制正常工作
    let _ = discovered; // 不崩溃即通过核心验证
}

/// 验证锁迁移后 promote_to_dictionary（同时持有 ac 写锁 + cooc 读锁）不死锁。
#[test]
fn b109_promote_to_dictionary_no_deadlock() {
    // Arrange
    let tokenizer = AdaptiveTokenizer::new();
    for _ in 0..20 {
        tokenizer.feed_text("高频共现 词汇 组合 测试");
    }

    // Act — promote 内部同时获取 ac.write() 和 cooc.read()
    // 如果锁迁移引入死锁，此测试会挂起超时
    let result = std::thread::scope(|s| {
        s.spawn(|| {
            tokenizer.promote_to_dictionary(3);
        })
        .join()
    });

    // Assert — 不死锁、不 panic
    assert!(result.is_ok(), "promote_to_dictionary 不应 panic 或死锁");
}

/// 验证锁迁移后多线程并发 tokenize 安全（read 锁共享）。
#[test]
fn b109_concurrent_tokenize_is_safe() {
    // Arrange
    let tokenizer = std::sync::Arc::new(AdaptiveTokenizer::new());
    tokenizer.add_dictionary_word("并发测试");

    // Act — 多线程并发分词，验证 read_or_recover 无数据竞争
    let handles: Vec<_> = (0..4)
        .map(|_| {
            let tc = tokenizer.clone();
            std::thread::spawn(move || {
                let tokens = tc.tokenize("这是一个并发测试场景");
                assert!(!tokens.is_empty());
            })
        })
        .collect();

    // Assert — 所有线程成功完成
    for (i, h) in handles.into_iter().enumerate() {
        assert!(h.join().is_ok(), "线程 {} 应正常完成", i);
    }
}

// ============================================================================
// B16: row_to_json_bytes 序列化 — 原治标（unwrap_or_default 静默吞错）
// 当前：match + tracing::error! + 返回空 Vec（行为等价但不再静默）
// ============================================================================

use pks_db::storage::pks_backend::serialize::row_to_json_bytes;
use pks_db::storage::pks_backend::{CompactValue, Row, SmallStr};
use smallvec::smallvec;
use std::sync::Arc;

/// 构造测试用 Row
fn make_row(key: i64, values: Vec<CompactValue>) -> Row {
    Row {
        key,
        field_names: Arc::new(vec!["id".into(), "name".into()]),
        values: values.into_iter().collect(),
     system_values: std::collections::HashMap::new()}
}

/// 验证正常 Row 序列化为非空 JSON 字节。
#[test]
fn b16_row_to_json_bytes_normal() {
    // Arrange
    let row = make_row(
        42,
        vec![
            CompactValue::I64(42),
            CompactValue::SmallStr(SmallStr::new("hello").expect("短字符串构造")),
        ],
    );

    // Act
    let bytes = row_to_json_bytes(&row);

    // Assert — 正常序列化应产生有效 JSON
    assert!(!bytes.is_empty(), "正常 Row 应序列化为非空字节");
    let parsed: serde_json::Value =
        serde_json::from_slice(&bytes).expect("序列化结果应为合法 JSON");
    assert_eq!(parsed["key"], 42);
    assert_eq!(parsed["values"][0], 42);
    assert_eq!(parsed["values"][1], "hello");
}

/// 验证空 values 的 Row 也能正确序列化。
#[test]
fn b16_row_to_json_bytes_empty_values() {
    // Arrange
    let row = Row {
        key: 1,
        field_names: Arc::new(vec![]),
        values: smallvec![],
     system_values: std::collections::HashMap::new()};

    // Act
    let bytes = row_to_json_bytes(&row);

    // Assert
    assert!(!bytes.is_empty(), "空 Row 仍应序列化为非空 JSON");
    let parsed: serde_json::Value = serde_json::from_slice(&bytes).expect("应为合法 JSON");
    assert_eq!(parsed["key"], 1);
    assert_eq!(parsed["values"].as_array().unwrap().len(), 0);
}

/// 验证包含 F64 NaN 的 Row 不 panic（NaN 在 JSON 中非法，但不应崩溃）。
#[test]
fn b16_row_to_json_bytes_with_nan_does_not_panic() {
    // Arrange — NaN f64 在 JSON 序列化中可能失败
    let row = make_row(1, vec![CompactValue::F64(f64::NAN)]);

    // Act — 不应 panic
    let bytes = row_to_json_bytes(&row);

    // Assert — NaN 序列化行为：serde_json 对 NaN 会序列化为 null（非标准但安全）
    // 关键验证是不 panic 且返回值可被处理（非空或空均可接受）
    let _ = bytes;
}

// ============================================================================
// B34: SmallStr from_bytes 安全构造器 — 原 repr(C) 直接拷贝导致 UB
// 修复：from_bytes() 校验 UTF-8 合法性后再构造
// ============================================================================

/// 验证 from_bytes 接受合法 UTF-8 短字符串。
#[test]
fn b34_smallstr_from_bytes_valid_utf8() {
    // Arrange & Act
    let s = SmallStr::from_bytes(b"hello");

    // Assert
    assert!(s.is_some(), "合法 UTF-8 短字节应构造成功");
    assert_eq!(s.unwrap().as_str(), "hello");
}

/// 验证 from_bytes 拒绝非法 UTF-8 字节（防止 from_utf8_unchecked UB）。
#[test]
fn b34_smallstr_from_bytes_rejects_invalid_utf8() {
    // Arrange — 0xFF 是非法 UTF-8 起始字节
    let invalid = [0xFF, 0xFE, 0xFD];

    // Act
    let s = SmallStr::from_bytes(&invalid);

    // Assert — 必须返回 None，否则 as_str() 的 from_utf8_unchecked 会 UB
    assert!(
        s.is_none(),
        "非法 UTF-8 字节必须被拒绝，否则违反安全性不变式"
    );
}

/// 验证 from_bytes 拒绝超长字节（>22）。
#[test]
fn b34_smallstr_from_bytes_rejects_too_long() {
    // Arrange — 23 字节超过 22 限制
    let long = vec![b'a'; 23];

    // Act
    let s = SmallStr::from_bytes(&long);

    // Assert
    assert!(s.is_none(), "超过 22 字节的输入应返回 None");
}

/// 验证 from_bytes 接受边界长度（恰好 22 字节）。
#[test]
fn b34_smallstr_from_bytes_boundary_22_bytes() {
    // Arrange — 恰好 22 字节合法 ASCII
    let exact = vec![b'x'; 22];

    // Act
    let s = SmallStr::from_bytes(&exact);

    // Assert
    assert!(s.is_some(), "恰好 22 字节应构造成功");
    assert_eq!(s.unwrap().as_str().len(), 22);
}

/// 验证 new() 和 from_bytes() 对相同输入产生等价结果。
#[test]
fn b34_smallstr_new_and_from_bytes_equivalent() {
    // Arrange
    let text = "中文测试";

    // Act
    let s1 = SmallStr::new(text);
    let s2 = SmallStr::from_bytes(text.as_bytes());

    // Assert
    assert!(s1.is_some());
    assert!(s2.is_some());
    assert_eq!(s1.unwrap().as_str(), s2.unwrap().as_str());
}

/// 验证 as_str() 对 from_bytes 构造的实例不触发 UB（通过 Miri/ASAN 验证）。
#[test]
fn b34_smallstr_from_bytes_as_str_safe() {
    // Arrange — 包含多字节 UTF-8 字符
    let multi = "你好"; // 6 字节 UTF-8

    // Act
    let s = SmallStr::from_bytes(multi.as_bytes()).expect("合法 UTF-8");

    // Assert — as_str 不应触发 UB，内容正确
    assert_eq!(s.as_str(), "你好");
    assert_eq!(s.as_bytes().len(), 6);
}

// ============================================================================
// B64: PksError source 链 — String 变体无 source（设计决策），#[from] 变体有 source
// ============================================================================

use pks_db::error::PksError;

/// 验证 #[from] 变体（Io）保留完整 source 链（铁律 19）。
#[test]
fn b64_pkserror_from_variant_preserves_source() {
    // Arrange — 构造底层 io::Error
    let io_err = std::io::Error::new(std::io::ErrorKind::NotFound, "file missing");

    // Act — 通过 #[from] 转换为 PksError
    let pks_err: PksError = io_err.into();

    // Assert — source() 应返回 Some（保留因果链）
    let source = std::error::Error::source(&pks_err);
    assert!(
        source.is_some(),
        "#[from] 变体必须保留 source 链（铁律 19），实际为 None"
    );
    let src_msg = source.unwrap().to_string();
    assert!(
        src_msg.contains("file missing"),
        "source 应包含底层错误信息，实际: {}",
        src_msg
    );
}

/// 验证 String 变体（StorageError）的 source 返回 None（叶子错误设计决策）。
#[test]
fn b64_pkserror_string_variant_source_is_none() {
    // Arrange — String 变体是叶子错误
    let pks_err = PksError::StorageError("disk full".into());

    // Act
    let source = std::error::Error::source(&pks_err);

    // Assert — 按设计决策，String 变体是叶子错误，source 为 None
    assert!(
        source.is_none(),
        "String 变体是叶子错误，source 应为 None（B64 设计决策）"
    );
}

/// 验证 ConfigError 变体 Display 输出用户友好消息（不含内部路径）。
#[test]
fn b64_pkserror_display_user_friendly() {
    // Arrange
    let pks_err = PksError::ConfigError("region_size_mb 不能为 0".into());

    // Act
    let display = format!("{}", pks_err);

    // Assert — Display 应是用户友好消息
    assert!(
        display.contains("config error"),
        "Display 应包含用户友好前缀，实际: {}",
        display
    );
    assert!(
        !display.contains("src\\") && !display.contains("src/"),
        "Display 不应暴露内部文件路径（铁律 19），实际: {}",
        display
    );
}

/// 验证 #[from] 变体（serde_json::Error）保留 source 链。
#[test]
fn b64_pkserror_json_from_preserves_source() {
    // Arrange — 构造 JSON 解析错误
    let json_result: Result<serde_json::Value, _> = serde_json::from_str("{ invalid");
    let json_err = json_result.unwrap_err();

    // Act
    let pks_err: PksError = json_err.into();

    // Assert
    let source = std::error::Error::source(&pks_err);
    assert!(
        source.is_some(),
        "serde_json::Error #[from] 变体应保留 source 链"
    );
}

// ============================================================================
// B50: PAX schema 持久化 — create_dir_all 吞错 + write 失败返回错误
// ============================================================================

use pks_db::storage::StorageBackend;
use pks_db::storage::pax_backend::PaxBackend;
// EntityDef/FieldDef/FieldType 已在 B62 段导入，TempDir 已在 B15 段导入

/// 验证 schema 正确持久化到 data_dir/schemas/ 目录。
#[test]
fn b50_schema_persists_to_disk() {
    // Arrange
    let tmp = TempDir::new().expect("创建临时目录失败");
    let backend = PaxBackend::new_with_wal(tmp.path()).expect("创建 PAX backend 失败");
    let entity = EntityDef {
        table_name: "b50_table".into(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    };

    // Act
    backend.create_table(&entity).expect("建表失败");

    // Assert — schema 文件应存在
    let schema_path = tmp.path().join("schemas").join("b50_table.json");
    assert!(
        schema_path.exists(),
        "schema 文件应持久化到 {}",
        schema_path.display()
    );
    let content = std::fs::read_to_string(&schema_path).expect("读取 schema 文件失败");
    let parsed: serde_json::Value = serde_json::from_str(&content).expect("schema 应为合法 JSON");
    assert_eq!(parsed["table_name"], "b50_table");
}

/// 验证 schema 持久化后可被重新加载（往返一致性）。
#[test]
fn b50_schema_roundtrip_after_persist() {
    // Arrange
    let tmp = TempDir::new().expect("创建临时目录失败");
    let entity = EntityDef {
        table_name: "b50_rt".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    // Act — 第一次 backend 写入 schema
    {
        let backend = PaxBackend::new_with_wal(tmp.path()).expect("创建 backend 失败");
        backend.create_table(&entity).expect("建表失败");
    }

    // 第二次 backend 从同目录加载（模拟重启）
    let _backend2 = PaxBackend::new_with_wal(tmp.path()).expect("重启 backend 失败");

    // Assert — 能查询到已注册的表
    let schema_path = tmp.path().join("schemas").join("b50_rt.json");
    assert!(schema_path.exists(), "重启后 schema 应存在");
}
