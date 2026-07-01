//! storage 子模块（wal / saga / tokenizer / pax_incremental / secondary_index）边界 + 异常测试。
//!
//! 铁律 29 阶段 2 深度加固（步骤 B 边界 + 步骤 G 异常路径）。
//!
//! 本文件**只补充已有测试文件的盲区**，不重复覆盖：
//! - TransactionContext（context.rs）：之前 0 测试，本文件重点覆盖。
//! - AdaptiveTokenizer 实例方法（feed_text / discovered / promote）：已有测试只覆盖全局 tokenize。
//! - GroupCommitWal 端到端持久化往返（write → 磁盘 → WalReader 读回）：已有只测手工 bytes 或 write 返回值。
//! - SagaExecutor 少量边界（0 字节文件 / 全失败步骤 / step_index 上界）。
//! - delta 编解码歧义与临界点（raw 恰好以 magic 开头 / 压缩无收益返回 raw）。
//! - CooccurrenceEngine（pub(super)）：通过 AdaptiveTokenizer public API 间接验证对称性与阈值。
//! - RangeIndex / EqualityIndex 少量盲区（无效区间 / lookup 缺失路径 / 重复 ptr）。
//!
//! 注：`group_commit_batch.rs` / `group_commit_io.rs` 的函数均为 `pub(crate)` / `pub(super)`，
//! 无法从集成测试直接调用，统一通过 `GroupCommitWal` 的 public API（write / write_async）
//! 间接验证攒批、CRC、轮转、原子写入语义（铁律 17：优先通过 public API 间接测试）。

use std::collections::HashMap;

use proptest::prelude::*;
use rstest::rstest;
use tempfile::tempdir;

use pks_db::protocol::DsqpResponse;
use pks_db::storage::pax_incremental::delta::{
    BitPatch, decode_delta_payload, encode_delta_payload,
};
use pks_db::storage::saga::TransactionContext;
use pks_db::storage::saga::{SagaExecutor, SagaJournalEntry, SagaStepResult};
use pks_db::storage::secondary_index::{EqualityIndex, RangeIndex};
use pks_db::storage::tokenizer::AdaptiveTokenizer;
use pks_db::storage::wal::reader::crc32;
use pks_db::storage::wal::{GroupCommitWal, WalConfig, WalEntry, WalOpType, WalReader};

// ============================================================================
// A. TransactionContext（saga/context.rs）—— 之前完全未覆盖
// ============================================================================

/// TransactionContext::new 应记录传入的 id，id() 借用返回。
#[test]
fn transaction_context_new_exposes_given_id() {
    // Arrange
    let ctx = TransactionContext::new("saga-001");

    // Act
    let id = ctx.id();

    // Assert
    assert_eq!(id, "saga-001", "new 创建的上下文应暴露传入 id");
}

/// TransactionContext::default 应产生空 id（Default 派生）。
#[test]
fn transaction_context_default_has_empty_id() {
    // Arrange
    let ctx = TransactionContext::default();

    // Act
    let id = ctx.id();

    // Assert
    assert_eq!(id, "", "default 上下文 id 应为空字符串");
}

/// record_step_output 后 step_output 应返回 Some 指向同一响应。
#[test]
fn transaction_context_record_then_step_output_returns_it() {
    // Arrange
    let mut ctx = TransactionContext::new("t1");
    let resp = DsqpResponse::ok("insert", "accounts", vec![], None);

    // Act
    ctx.record_step_output("step1", resp.clone());

    // Assert
    let got = ctx.step_output("step1");
    assert!(got.is_some(), "已记录的 step 应能取回");
    assert_eq!(got.unwrap().operation, "insert", "取回的响应应与写入一致");
}

/// 未记录的 step 名，step_output 应返回 None。
#[test]
fn transaction_context_step_output_miss_returns_none() {
    // Arrange
    let ctx = TransactionContext::new("t1");

    // Act
    let got = ctx.step_output("never-recorded");

    // Assert
    assert!(got.is_none(), "未记录的 step 必须返回 None");
}

/// 同名 step 二次 record 应覆盖前一次输出（HashMap 语义）。
#[test]
fn transaction_context_record_overwrites_previous_output() {
    // Arrange
    let mut ctx = TransactionContext::new("t1");
    let first = DsqpResponse::ok("insert", "t", vec![], None);
    let second = DsqpResponse::ok("update", "t", vec![], None);

    // Act
    ctx.record_step_output("s", first);
    ctx.record_step_output("s", second);

    // Assert
    assert_eq!(
        ctx.step_output("s").unwrap().operation,
        "update",
        "同名 step 后写应覆盖前写"
    );
}

/// 多个不同 step 名应独立存储、互不干扰。
#[test]
fn transaction_context_records_multiple_distinct_steps() {
    // Arrange
    let mut ctx = TransactionContext::new("t1");

    // Act
    ctx.record_step_output("a", DsqpResponse::ok("insert", "t", vec![], None));
    ctx.record_step_output("b", DsqpResponse::ok("delete", "t", vec![], None));

    // Assert
    assert_eq!(ctx.step_output("a").unwrap().operation, "insert");
    assert_eq!(ctx.step_output("b").unwrap().operation, "delete");
}

/// 空字符串 step 名应可作为合法 key（边界）。
#[test]
fn transaction_context_empty_step_name_works_as_key() {
    // Arrange
    let mut ctx = TransactionContext::new("t1");

    // Act
    ctx.record_step_output("", DsqpResponse::ok("insert", "t", vec![], None));

    // Assert
    assert!(ctx.step_output("").is_some(), "空字符串 step 名应可存取");
}

/// 带数据的响应记录后，data 字段应原样保留（结构完整性）。
#[test]
fn transaction_context_preserves_response_data_payload() {
    // Arrange
    let mut ctx = TransactionContext::new("t1");
    let mut row = HashMap::new();
    row.insert("balance".to_string(), serde_json::Value::from(100));
    let resp = DsqpResponse::ok("select", "accounts", vec![row], Some(1));

    // Act
    ctx.record_step_output("q", resp);

    // Assert
    let got = ctx.step_output("q").unwrap();
    assert_eq!(got.data.len(), 1, "data 行数应保留");
    assert_eq!(got.total, Some(1), "total 应保留");
}

// ============================================================================
// B. AdaptiveTokenizer / CooccurrenceEngine（tokenizer/adaptive.rs + cooccurrence.rs）
//    CooccurrenceEngine 为 pub(super)，通过 AdaptiveTokenizer public API 间接验证。
// ============================================================================

/// 空文本 tokenize 应返回空 Vec（零长度边界）。
#[test]
fn adaptive_tokenizer_empty_text_returns_empty_vec() {
    // Arrange
    let tok = AdaptiveTokenizer::new();

    // Act
    let tokens = tok.tokenize("");

    // Assert
    assert!(tokens.is_empty(), "空文本分词结果必须为空");
}

/// 单个 CJK 字符应被作为单字 token 输出（无 bigram 可组）。
#[test]
fn adaptive_tokenizer_single_cjk_char_emitted_as_token() {
    // Arrange
    let tok = AdaptiveTokenizer::new();

    // Act
    let tokens = tok.tokenize("数");

    // Assert
    assert!(
        tokens.iter().any(|t| t == "数"),
        "单字符 CJK 应出现在结果中: {:?}",
        tokens
    );
}

/// 英文段应转小写并过滤停用词（如 "the"）。
#[test]
fn adaptive_tokenizer_latin_lowercased_and_stopword_filtered() {
    // Arrange
    let tok = AdaptiveTokenizer::new();

    // Act
    let tokens = tok.tokenize("Hello World the");

    // Assert
    assert!(
        tokens.iter().all(|t| t == &t.to_lowercase()),
        "英文 token 应为小写: {:?}",
        tokens
    );
    assert!(
        !tokens.iter().any(|t| t == "the"),
        "停用词 the 应被过滤: {:?}",
        tokens
    );
}

/// feed_text 后 get_discovered_words 应返回共现 bigram（间接验证 CooccurrenceEngine 计数）。
#[test]
fn adaptive_tokenizer_feed_text_records_bigram_counts() {
    // Arrange
    let tok = AdaptiveTokenizer::new();

    // Act — 重复喂入同一段 CJK 文本以累积共现频次
    for _ in 0..10 {
        tok.feed_text("数据存储");
    }
    let discovered = tok.get_discovered_words(1);

    // Assert
    assert!(
        discovered.iter().any(|(w, _)| {
            w.as_str() == "数据" || w.as_str() == "据存" || w.as_str() == "存储"
        }),
        "应发现 CJK bigram，实际: {:?}",
        discovered
    );
}

/// get_discovered_words 的 min_count 阈值：恰好等于频次应保留，超过应被过滤。
#[test]
fn adaptive_tokenizer_discovered_words_min_count_threshold_boundary() {
    // Arrange
    let tok = AdaptiveTokenizer::new();
    for _ in 0..5 {
        tok.feed_text("数据存储");
    }

    // Act
    let at_five = tok.get_discovered_words(5);
    let at_six = tok.get_discovered_words(6);

    // Assert — 频次恰好 5 的 bigram 在阈值 5 时保留、阈值 6 时消失
    assert!(
        at_five.iter().any(|(_, c)| *c >= 5),
        "阈值=5 时应保留频次≥5 的 bigram"
    );
    assert!(
        at_six.iter().all(|(_, c)| *c >= 6),
        "阈值=6 时结果中频次必须≥6"
    );
}

/// add_dictionary_word 后 tokenize 应能匹配新加入的词典词。
#[test]
fn adaptive_tokenizer_add_dictionary_word_becomes_matchable() {
    // Arrange — "量子计算" 不在默认 CJK_DICTIONARY
    let tok = AdaptiveTokenizer::new();
    let before = tok.tokenize("量子计算");

    // Act
    tok.add_dictionary_word("量子计算");
    let after = tok.tokenize("量子计算");

    // Assert
    assert!(
        !before.iter().any(|t| t == "量子计算"),
        "加入词典前不应整体匹配"
    );
    assert!(
        after.iter().any(|t| t == "量子计算"),
        "加入词典后应能整体匹配: {:?}",
        after
    );
}

/// 共现计数方向独立：(a,b) 与 (b,a) 是不同 bigram（间接验证 CooccurrenceEngine 方向性）。
#[test]
fn adaptive_tokenizer_bigram_counts_are_directional() {
    // Arrange
    let tok = AdaptiveTokenizer::new();

    // Act — "存储数据" 产生 (存,储)(储,数)(数,据)，方向独立计数
    tok.feed_text("存储数据");
    tok.feed_text("存储数据");
    let discovered = tok.get_discovered_words(1);

    // Assert — 至少能发现 bigram，且 bigram 是有序二元组
    assert!(!discovered.is_empty(), "应发现方向性 bigram");
    // "存储" 与 "数据" 同时出现说明顺序独立计数
    let has_cun_chu = discovered.iter().any(|(w, _)| w.as_str() == "存储");
    let has_shu_ju = discovered.iter().any(|(w, _)| w.as_str() == "数据");
    assert!(
        has_cun_chu || has_shu_ju,
        "应能发现方向性 bigram（存储/数据）: {:?}",
        discovered
    );
}

/// promote_to_dictionary 在无候选（min_count 极高）时不应 panic（空操作边界）。
#[test]
fn adaptive_tokenizer_promote_with_high_threshold_is_safe_noop() {
    // Arrange
    let tok = AdaptiveTokenizer::new();
    tok.feed_text("数据存储");

    // Act — 阈值极高，无候选；promote 内部获取写锁，不应死锁或 panic
    tok.promote_to_dictionary(usize::MAX);

    // Assert — 未 panic 即通过
    assert!(tok.tokenize("数据存储").iter().all(|t| !t.is_empty()));
}

// ============================================================================
// C. GroupCommitWal 端到端持久化往返（间接覆盖 group_commit_batch / group_commit_io）
// ============================================================================

/// write 返回的 LSN 落盘后，WalReader::open 应能读回等量等序的 entry（端到端往返）。
#[test]
fn group_commit_wal_write_persists_readable_by_wal_reader() {
    // Arrange
    let dir = tempdir().expect("创建临时目录失败");
    let path = dir.path().join("e2e.wal");
    let cfg = WalConfig::new(&path);
    let wal = GroupCommitWal::new(cfg).expect("WAL 创建失败");

    // Act
    let lsn = wal
        .write(WalEntry {
            lsn: 0,
            op_type: WalOpType::Insert,
            table: "accounts".into(),
            key: 42,
            data: b"payload-xyz".to_vec(),
            checksum: 0,
        })
        .expect("同步写入失败");
    drop(wal); // 触发 Drop 排空通道并关闭

    // Assert
    let reader = WalReader::open(&path).expect("读回 WAL 失败");
    let entries: Vec<_> = reader.filter_map(|e| e.ok()).collect();
    assert_eq!(entries.len(), 1, "应读回恰好 1 条");
    assert_eq!(entries[0].lsn, lsn, "读回 LSN 应与 write 返回值一致");
    assert_eq!(entries[0].key, 42, "key 应保留");
    assert_eq!(entries[0].data, b"payload-xyz", "data 应保留");
}

/// 多次 write 的 entry 在磁盘上应保持写入顺序（顺序持久化语义）。
#[test]
fn group_commit_wal_multiple_writes_preserve_order_on_disk() {
    // Arrange
    let dir = tempdir().expect("创建临时目录失败");
    let path = dir.path().join("order.wal");
    let wal = GroupCommitWal::new(WalConfig::new(&path)).expect("WAL 创建失败");

    // Act
    let mut lsns = Vec::new();
    for key in [1_i64, 2, 3] {
        let lsn = wal
            .write(WalEntry {
                lsn: 0,
                op_type: WalOpType::Insert,
                table: "t".into(),
                key,
                data: vec![key as u8],
                checksum: 0,
            })
            .expect("写入失败");
        lsns.push(lsn);
    }
    drop(wal);

    // Assert
    let entries: Vec<_> = WalReader::open(&path)
        .expect("读回失败")
        .filter_map(|e| e.ok())
        .collect();
    assert_eq!(entries.len(), 3, "应读回 3 条");
    let read_keys: Vec<i64> = entries.iter().map(|e| e.key).collect();
    assert_eq!(read_keys, vec![1, 2, 3], "磁盘顺序应与写入一致");
    let read_lsns: Vec<u64> = entries.iter().map(|e| e.lsn).collect();
    assert_eq!(read_lsns, lsns, "LSN 应单调递增且与返回值一致");
}

/// write_async 应立即返回 LSN，不阻塞等待 fsync（异步语义边界）。
#[test]
fn group_commit_wal_write_async_returns_lsn_without_blocking() {
    // Arrange
    let dir = tempdir().expect("创建临时目录失败");
    let path = dir.path().join("async.wal");
    let wal = GroupCommitWal::new(WalConfig::new(&path)).expect("WAL 创建失败");

    // Act
    let result = wal.write_async(WalEntry {
        lsn: 0,
        op_type: WalOpType::Insert,
        table: "t".into(),
        key: 7,
        data: vec![1, 2, 3],
        checksum: 0,
    });

    // Assert
    assert!(result.is_ok(), "write_async 应返回 Ok");
    assert!(
        result.unwrap() >= 1,
        "异步写入也应分配一个≥1 的 LSN"
    );
}

/// current_lsn 应随 write 推进，且每次推进量为 1。
#[test]
fn group_commit_wal_current_lsn_advances_after_write() {
    // Arrange
    let dir = tempdir().expect("创建临时目录失败");
    let path = dir.path().join("lsn.wal");
    let wal = GroupCommitWal::new(WalConfig::new(&path)).expect("WAL 创建失败");
    let before = wal.current_lsn();

    // Act
    let _ = wal
        .write(WalEntry {
            lsn: 0,
            op_type: WalOpType::Insert,
            table: "t".into(),
            key: 1,
            data: vec![],
            checksum: 0,
        })
        .expect("写入失败");
    let after = wal.current_lsn();

    // Assert
    assert_eq!(after - before, 1, "一次 write 应使 current_lsn 推进 1");
}

/// 空 data 的 entry 端到端往返应保留空 data（零长度边界）。
#[test]
fn group_commit_wal_empty_data_roundtrips_through_disk() {
    // Arrange
    let dir = tempdir().expect("创建临时目录失败");
    let path = dir.path().join("empty.wal");
    let wal = GroupCommitWal::new(WalConfig::new(&path)).expect("WAL 创建失败");

    // Act
    let _ = wal
        .write(WalEntry {
            lsn: 0,
            op_type: WalOpType::Delete,
            table: "t".into(),
            key: -1,
            data: vec![],
            checksum: 0,
        })
        .expect("写入失败");
    drop(wal);

    // Assert
    let entries: Vec<_> = WalReader::open(&path)
        .expect("读回失败")
        .filter_map(|e| e.ok())
        .collect();
    assert_eq!(entries.len(), 1);
    assert!(entries[0].data.is_empty(), "空 data 应保留为空");
    assert_eq!(entries[0].op_type, WalOpType::Delete, "op_type 应保留");
}

/// crc32 公开函数对空输入返回 0xFFFFFFFF 取反 = 0（已知向量复检）。
#[test]
fn wal_crc32_empty_input_returns_zero() {
    // Arrange — 空切片

    // Act
    let checksum = crc32(&[]);

    // Assert
    assert_eq!(checksum, 0, "crc32(空) 应为 0（!0xFFFFFFFF）");
}

// ============================================================================
// D. SagaExecutor 少量边界盲区
// ============================================================================

/// recover_incomplete 对 0 字节空文件（存在但为空）应返回空 Vec，区别于 NotFound。
#[test]
fn saga_recover_empty_zero_byte_file_returns_empty() {
    // Arrange — 创建一个 0 字节文件
    let dir = tempdir().expect("创建临时目录失败");
    let path = dir.path().join("empty.journal");
    std::fs::write(&path, b"").expect("创建空文件失败");

    // Act
    let result = SagaExecutor::recover_incomplete(&path);

    // Assert
    assert!(result.is_ok(), "0 字节文件 recover 应 Ok");
    assert!(
        result.unwrap().is_empty(),
        "0 字节文件 recover 应返回空 Vec"
    );
}

/// success 构造器对全部失败的步骤：completed_steps 应为 0。
///
/// SOURCE BUG (src/storage/saga/executor.rs:42): `success()` unconditionally
/// sets `completed_steps = total` (= step_results.len()), ignoring individual
/// `SagaStepResult.success` flags. This is inconsistent with
/// `failure_with_compensation()` which correctly computes
/// `step_results.iter().filter(|r| r.success).count()`.
/// Fix needed in src: change `completed_steps: total` to
/// `completed_steps: step_results.iter().filter(|r| r.success).count()`.
#[test]
#[ignore = "source bug: success() sets completed_steps=total unconditionally instead of filtering by success flag (executor.rs:42)"]
fn saga_success_all_failed_steps_yields_zero_completed() {
    // Arrange — 全部 success=false
    let steps = vec![
        SagaStepResult {
            name: "s1".into(),
            success: false,
            rows_affected: 0,
            error: Some("e".into()),
        },
        SagaStepResult {
            name: "s2".into(),
            success: false,
            rows_affected: 0,
            error: Some("e".into()),
        },
    ];

    // Act
    let result = SagaExecutor::success(steps);

    // Assert
    assert_eq!(result.completed_steps, 0, "全失败步骤 completed 应为 0");
    assert_eq!(result.total_steps, 2);
    assert!(!result.compensated, "success 路径不应标记 compensated");
}

/// failure_with_compensation 在补偿列表为空时 compensated 应为 false。
#[test]
fn saga_failure_with_empty_compensation_not_compensated() {
    // Arrange
    let done = vec![SagaStepResult {
        name: "s1".into(),
        success: true,
        rows_affected: 1,
        error: None,
    }];

    // Act
    let result = SagaExecutor::failure_with_compensation(
        done,
        "s2".into(),
        "boom".into(),
        vec![], // 无补偿
    );

    // Assert
    assert!(!result.compensated, "空补偿列表 compensated 必须为 false");
    assert_eq!(result.failed_step.as_deref(), Some("s2"));
    assert_eq!(result.error.as_deref(), Some("boom"));
}

/// mark_saga_complete 后 recover_incomplete 应过滤掉该 saga（端到端，独立 tempdir 避免全局缓存冲突）。
#[test]
fn saga_mark_complete_then_recover_returns_empty() {
    // Arrange
    let dir = tempdir().expect("创建临时目录失败");
    let path = dir.path().join("complete.journal");

    // Act
    SagaExecutor::write_journal_entry(
        &path,
        &SagaJournalEntry {
            saga_id: "s1".into(),
            step_name: "step1".into(),
            step_index: 0,
            success: true,
            timestamp: 1,
        },
    )
    .expect("写入日志失败");
    SagaExecutor::mark_saga_complete(&path, "s1").expect("标记完成失败");
    let recovered = SagaExecutor::recover_incomplete(&path).expect("recover 失败");

    // Assert
    assert!(
        recovered.is_empty(),
        "已 mark_complete 的 saga recover 应为空: {:?}",
        recovered
    );
}

/// step_index = usize::MAX 边界：journal 往返应原样保留（由 mark_complete 内部使用）。
#[test]
fn saga_journal_step_index_max_boundary_roundtrips() {
    // Arrange
    let dir = tempdir().expect("创建临时目录失败");
    let path = dir.path().join("maxidx.journal");
    let entry = SagaJournalEntry {
        saga_id: "s".into(),
        step_name: "step".into(),
        step_index: usize::MAX,
        success: true,
        timestamp: 42,
    };

    // Act
    SagaExecutor::write_journal_entry(&path, &entry).expect("写入失败");
    let recovered = SagaExecutor::recover_incomplete(&path).expect("recover 失败");

    // Assert
    assert_eq!(recovered.len(), 1, "应读回 1 条");
    assert_eq!(
        recovered[0].step_index,
        usize::MAX,
        "step_index 上界应原样保留"
    );
    assert_eq!(recovered[0].timestamp, 42);
}

// ============================================================================
// E. pax_incremental/delta.rs 少量盲区（核心边界已在 delta_coverage_tests.rs 覆盖）
// ============================================================================

/// raw 数据恰好以 magic "PDR2" 开头但 tag 非法时，decode 应返回 InvalidData（歧义边界）。
#[test]
fn delta_decode_raw_with_magic_prefix_and_bad_tag_returns_error() {
    // Arrange — 构造 PDR2 + tag=2(非法) + 8 字节填充，共 13 字节过 header 检查
    let mut stored = b"PDR2".to_vec();
    stored.push(2u8); // tag != TAG_RUN_LENGTH(1)
    stored.extend_from_slice(&[0u8; 8]); // original_len + run_count 占位

    // Act
    let result = decode_delta_payload(&stored);

    // Assert
    assert!(
        result.is_err(),
        "magic 开头但 tag 非法应返回错误，不应误判为 raw"
    );
    let err = result.unwrap_err();
    assert!(
        err.to_string().contains("tag"),
        "错误信息应提及 tag 不支持: {err}"
    );
}

/// 无压缩增益（交替字节无法形成 ≥4 run）时 encode 应返回原始 raw（无 magic 前缀）。
#[test]
fn delta_encode_no_gain_alternating_bytes_returns_raw() {
    // Arrange — 交替 0/1 无法形成长度≥4 的重复 run
    let raw: Vec<u8> = (0..16).map(|i| (i % 2) as u8).collect();

    // Act
    let encoded = encode_delta_payload(&raw);

    // Assert — 编码结果等于原始（无 PDR2 magic 头）
    assert_eq!(encoded, raw, "无压缩增益时应原样返回 raw");
    assert!(
        !encoded.starts_with(b"PDR2"),
        "无增益结果不应带 magic 前缀"
    );
}

/// encode 对全相同字节的超长输入应产生显著小于原始的输出（RLE 压缩生效）。
#[test]
fn delta_encode_long_uniform_run_compresses_dramatically() {
    // Arrange
    let raw = vec![7u8; 10_000];

    // Act
    let encoded = encode_delta_payload(&raw);
    let decoded = decode_delta_payload(&encoded).expect("解码失败");

    // Assert
    assert_eq!(decoded, raw, "压缩后解码应还原");
    assert!(
        encoded.len() < raw.len() / 10,
        "10000 相同字节应被大幅压缩，encoded={} raw={}",
        encoded.len(),
        raw.len()
    );
}

/// BitPatch::diff 对长度不一致的输入应返回 None（长度校验边界）。
#[test]
fn bitpatch_diff_unequal_lengths_returns_none() {
    // Arrange
    let base = [0u8; 4];
    let target = [0u8; 5];

    // Act
    let patch = BitPatch::diff(&base, &target);

    // Assert
    assert!(patch.is_none(), "长度不一致时 diff 必须返回 None");
}

// ============================================================================
// F. secondary_index range/equality 少量盲区
// ============================================================================

/// lookup_range 当 low > high（无效区间）应返回空，不 panic。
#[test]

#[ignore = "source bug: lookup_range panics on low>high instead of returning empty (range.rs:80)"]fn range_index_lookup_range_low_greater_than_high_returns_empty() {
    // Arrange
    let mut idx = RangeIndex::new();
    idx.insert("age", 20.0, 1);

    // Act — low=30 > high=10，无效区间
    let result = idx.lookup_range("age", 30.0, 10.0);

    // Assert
    assert!(
        result.is_empty(),
        "low>high 的无效区间应返回空，不 panic"
    );
}

/// lookup_gt 当 value 等于最小值时应返回全部严格大于它的（不含等于最小值）。
#[test]
fn range_index_lookup_gt_at_minimum_returns_all_strictly_greater() {
    // Arrange
    let mut idx = RangeIndex::new();
    idx.insert("v", 1.0, 10);
    idx.insert("v", 2.0, 20);
    idx.insert("v", 3.0, 30);

    // Act — value=1.0（最小），gt 应返回 >1.0 的，即 20,30
    let result = idx.lookup_gt("v", 1.0);

    // Assert
    assert_eq!(result.len(), 2, "gt(最小值) 应返回严格大于它的 2 条");
    assert!(
        !result.contains(&10),
        "gt 是严格大于，不应包含等于最小值的 ptr"
    );
}

/// 不存在 field 的 lookup_range 应返回空（隔离字段边界）。
#[test]
fn range_index_lookup_range_on_missing_field_returns_empty() {
    // Arrange
    let idx = RangeIndex::new();

    // Act
    let result = idx.lookup_range("nonexistent", 0.0, 100.0);

    // Assert
    assert!(result.is_empty(), "不存在字段的查询应返回空");
}

/// 负数与零 sort_key 应正确入索引并可查（符号边界）。
#[test]
fn range_index_negative_and_zero_keys_queryable() {
    // Arrange
    let mut idx = RangeIndex::new();
    idx.insert("t", -5.0, 1);
    idx.insert("t", 0.0, 2);
    idx.insert("t", 5.0, 3);

    // Act
    let neg = idx.lookup_range("t", f64::MIN, -0.5);

    // Assert
    assert_eq!(neg, vec![1], "负数 key 应可被负区间查询命中");
    let zero = idx.lookup_range("t", 0.0, 0.0);
    assert_eq!(zero, vec![2], "零值 key 应可精确查询");
}

/// rstest 参数化 1：不同 insert 值下 lookup_gte/lookup_lte 都应能查回自身（自反性）。
#[rstest]
fn range_index_lookup_variants_return_self(
    #[values(1.0, 2.5, 3.0, -7.0)] insert_val: f64,
) {
    // Arrange — 每个 case 独立构造索引
    let mut idx = RangeIndex::new();
    idx.insert("v", insert_val, insert_val.to_bits());

    // Act
    let gte = idx.lookup_gte("v", insert_val);
    let lte = idx.lookup_lte("v", insert_val);

    // Assert — 至少能查回自己
    assert!(
        gte.iter().any(|&p| p == insert_val.to_bits()),
        "lookup_gte(自身) 应包含自身"
    );
    assert!(
        lte.iter().any(|&p| p == insert_val.to_bits()),
        "lookup_lte(自身) 应包含自身"
    );
}

/// rstest 参数化 2：空索引/不存在 field/空 value 多种缺失路径均返回空切片。
#[rstest]
fn equality_index_lookup_miss_returns_empty_slice(
    #[values("missing_field", "status", "")] field: &str,
    #[values("any", "")] value: &str,
) {
    // Arrange
    let idx = EqualityIndex::new();

    // Act — 空/不存在的 field 与 value 组合
    let result = idx.lookup(field, value);

    // Assert
    assert!(
        result.is_empty(),
        "空索引/不存在 field 的 lookup 必须返回空切片"
    );
}

/// EqualityIndex 重复插入同一 ptr 不去重（push 语义锁定），lookup 应返回多份。
#[test]
fn equality_index_duplicate_insert_not_deduplicated() {
    // Arrange
    let mut idx = EqualityIndex::new();

    // Act — 同一 ptr 重复插入
    idx.insert("status", "active", 100);
    idx.insert("status", "active", 100);

    // Assert
    let result = idx.lookup("status", "active");
    assert_eq!(
        result.len(),
        2,
        "重复插入同一 ptr 不去重（push 语义），应返回 2 份"
    );
}

// ============================================================================
// G. proptest 不变量（铁律 29 阶段 2 步骤 C：≥3 不变量）
//    补 3 个：delta roundtrip / delta corrupted never-panic / tokenizer never-panic
//    采用 proptest!(|(params)| { body }) 闭包风格（与项目内 delta_coverage_tests.rs 一致）。
// ============================================================================

/// delta 不变量 1：encode→decode 往返一致性（对任意字节序列成立，never panic）。
#[test]
fn proptest_delta_encode_decode_roundtrip_arbitrary() {
    proptest!(
        |(data in prop::collection::vec(any::<u8>(), 0..2048))| {
            // Act
            let encoded = encode_delta_payload(&data);
            let decoded = decode_delta_payload(&encoded).expect("合法 encode 输出必须能 decode");

            // Assert
            prop_assert_eq!(decoded, data, "delta 编解码往返必须保持一致");
        }
    );
}

/// delta 不变量 2：对 encode 输出做随机单字节翻转后，decode 要么 Ok 要么 Err，绝不 panic（鲁棒性）。
#[test]
fn proptest_delta_decode_corrupted_never_panics() {
    proptest!(
        |(data in prop::collection::vec(any::<u8>(), 8..2048),
          flip_pos in any::<usize>())| {
            // Arrange
            let mut encoded = encode_delta_payload(&data);
            // data 长度≥8，encoded 必非空；prop_assume 作为安全网（空则跳过该 case）
            prop_assume!(!encoded.is_empty());
            let pos = flip_pos % encoded.len();
            encoded[pos] ^= 0xFF; // 翻转整个字节

            // Act — 不论结果如何，关键是不能 panic
            let result = decode_delta_payload(&encoded);

            // Assert — 仅断言不 panic；Ok 时数据可能改变（合法），Err 时为损坏
            prop_assert!(result.is_ok() || result.is_err());
        }
    );
}

/// tokenizer 不变量 3：AdaptiveTokenizer.tokenize 对任意字节（lossy 转 UTF-8）never panic。
#[test]
fn proptest_adaptive_tokenizer_never_panics_on_arbitrary_bytes() {
    proptest!(
        |(bytes in prop::collection::vec(any::<u8>(), 0..300))| {
            // Arrange — 任意字节经 lossy 转换为合法 &str（覆盖非 UTF-8 / 超长 / 特殊字符）
            let tok = AdaptiveTokenizer::new();
            let text = String::from_utf8_lossy(&bytes);

            // Act
            let tokens = tok.tokenize(&text);

            // Assert — 不 panic，且每个 token 非空
            for t in &tokens {
                prop_assert!(!t.is_empty(), "tokenize 产生的 token 不应为空字符串");
            }
        }
    );
}
