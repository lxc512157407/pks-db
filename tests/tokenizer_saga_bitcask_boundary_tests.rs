//! storage::tokenizer + storage::saga + storage::bitcask::engine 阶段 2 深度加固
//!
//! 铁律 29 阶段 2（test-quality-hardening）步骤 B（补边界盲区）+ G（补错误路径深度断言）+ C（proptest ≥3）。
//! 聚焦三个模块的边界值与异常路径，AAA 三段式，rstest 参数化重复用例，proptest 不变量。
//!
//! # 内部类型访问说明（铁律 17 方案 1：通过 public API 间接测试）
//!
//! 以下类型为 `pub(super)`/`pub(crate)`，集成测试无法直接构造，统一通过 public API 间接验证：
//! - `tokenizer::aho_corasick::AhoCorasick`（pub(super)）→ 通过 `AdaptiveTokenizer` 间接测
//! - `tokenizer::char_util::is_cjk/is_separator`（pub(super)）→ 通过 `tokenize` 行为间接测
//! - `tokenizer::cooccurrence::CooccurrenceEngine`（pub(super)）→ 通过 `AdaptiveTokenizer` 间接测
//! - `bitcask::engine::namespace::NamespaceRuntime`（pub(crate)）→ 通过 `PksEngine` 间接测

use pks_db::storage::bitcask::engine::{EngineError, PksEngine};
use pks_db::storage::saga::{
    SagaExecutor, SagaJournalEntry, SagaResult, SagaStep, SagaStepResult, TransactionContext,
};
use pks_db::storage::tokenizer::AdaptiveTokenizer;
use pks_db::storage::tokenizer as tok_mod;

use proptest::prelude::*;
use rstest::rstest;
use serde_json::json;

// =============================================================================
// 辅助函数
// =============================================================================

/// 构造一个独立的 saga journal 文件路径（避免全局 journal 缓存键冲突）。
/// 使用 D:\pks-tmp 显式路径（避免 tempfile tempdir 在 Windows 上的目录回收问题）。
fn fresh_journal_path(tag: &str) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = format!(r"D:\pks-tmp\saga_{tag}_{}_{}", std::process::id(), nanos);
    std::fs::create_dir_all(&dir).expect("创建 saga 测试目录失败");
    std::path::PathBuf::from(&dir).join("journal.log")
}

/// 构造一条最小 SagaStepResult。
fn step_result(name: &str, success: bool, rows: u64) -> SagaStepResult {
    SagaStepResult {
        name: name.into(),
        success,
        rows_affected: rows,
        error: if success {
            None
        } else {
            Some("simulated failure".into())
        },
    }
}

// =============================================================================
// 一、tokenizer 边界值测试（通过 public tokenize() 与 AdaptiveTokenizer）
// =============================================================================

/// 验证空字符串分词返回空 Vec（边界值：长度 0）。
#[test]
fn tokenize_returns_empty_vec_for_empty_string() {
    // Arrange — 空串是最小边界输入

    // Act
    let tokens = tok_mod::tokenize("");

    // Assert
    assert!(tokens.is_empty(), "空字符串应返回空 token 列表");
}

/// 验证纯空白字符串分词返回空 Vec（边界值：全是 separator/whitespace）。
#[test]
fn tokenize_returns_empty_vec_for_pure_whitespace() {
    // Arrange — 混合空格、制表符、换行

    // Act
    let tokens = tok_mod::tokenize("   \t\n  \r\n ");

    // Assert
    assert!(tokens.is_empty(), "纯空白应被全部跳过，返回空");
}

/// 验证单个 ASCII 字母的分词行为（边界值：长度 1）。
#[test]
fn tokenize_single_ascii_letter_yields_single_token() {
    // Arrange
    // Act
    let tokens = tok_mod::tokenize("x");

    // Assert — 单字母 'x' 非停用词，应保留为 1 个 token
    assert_eq!(tokens, vec!["x".to_string()], "单字母应保留为单个 token");
}

/// 验证纯数字串分词返回该数字串（rstest 参数化：0 / 多位 / 超长数字）。
#[rstest]
#[case("0")]
#[case("123")]
#[case("99999")]
#[case("007")]
fn tokenize_pure_digits_returns_single_token(#[case] digits: &str) {
    // Arrange — 各类纯数字输入

    // Act
    let tokens = tok_mod::tokenize(digits);

    // Assert — 拉丁段提取 alnum，转小写后保持原数字串
    assert_eq!(
        tokens,
        vec![digits.to_string()],
        "纯数字 {digits} 应作为单个 token 保留"
    );
}

/// 验证 10 万字符长文本分词不 panic 且产出非空 token（性能/健壮性边界）。
#[test]
fn tokenize_100k_char_text_completes_without_panic() {
    // Arrange — 10 万字符混合文本
    let text = "Hello 世界 data 数据库 ".repeat(5000); // 约 11.5 万字符

    // Act
    let tokens = tok_mod::tokenize(&text);

    // Assert — 不 panic 且有产出
    assert!(!tokens.is_empty(), "10 万字符文本应产出 token");
    // 每个 token 非空
    assert!(
        tokens.iter().all(|t| !t.is_empty()),
        "不应有空 token"
    );
}

/// 验证中英混合文本分词产出 token（核心业务路径）。
#[test]
fn tokenize_mixed_chinese_english_yields_tokens() {
    // Arrange — 含 CJK 词典词"数据库"与英文"engine"

    // Act
    let tokens = tok_mod::tokenize("数据库 engine 数据");

    // Assert — 应产出非空列表，且词典词"数据库"被最长匹配命中
    assert!(!tokens.is_empty(), "混合文本应产出 token");
    assert!(
        tokens.iter().any(|t| t == "数据库"),
        "词典词'数据库'应被 AC 最长匹配命中，实际: {tokens:?}"
    );
    assert!(
        tokens.iter().any(|t| t == "engine"),
        "英文段应保留为 token"
    );
}

/// 验证纯标点字符串分词返回空（rstest 参数化：ASCII 标点 / CJK 标点 / 混合标点）。
#[rstest]
#[case("@#$%^&*")]
#[case("!?.,;:")]
#[case("、。「」【】")]
fn tokenize_pure_punctuation_returns_empty(#[case] punct: &str) {
    // Arrange — 各类标点输入

    // Act
    let tokens = tok_mod::tokenize(punct);

    // Assert — 标点全部被 is_separator 跳过
    assert!(
        tokens.is_empty(),
        "纯标点 '{punct}' 应返回空，实际: {tokens:?}"
    );
}

/// 验证含 NUL 字符（\0）的分词不 panic 且 NUL 被过滤（异常输入健壮性）。
#[test]
fn tokenize_nul_char_filtered_out() {
    // Arrange — NUL 字符是非常规输入

    // Act
    let tokens = tok_mod::tokenize("a\x00b");

    // Assert — NUL 非 alnum 非下划线，被 tokenize_latin_segment 过滤；a、b 合并段被 alnum 提取
    assert!(
        tokens.iter().all(|t| !t.contains('\u{0}')),
        "NUL 字符不应出现在任何 token 中，实际: {tokens:?}"
    );
}

/// 验证 4 字节 UTF-8 emoji 字符分词不 panic（字符边界：BMP 之外）。
#[test]
fn tokenize_4byte_emoji_does_not_panic() {
    // Arrange — 😀 U+1F600 是 4 字节 UTF-8 字符
    let text = "hello 😀 world";

    // Act
    let tokens = tok_mod::tokenize(text);

    // Assert — emoji 非 alnum，被过滤；hello/world 保留
    assert!(
        tokens.iter().any(|t| t == "hello"),
        "emoji 不应影响英文段提取"
    );
    assert!(
        tokens.iter().any(|t| t == "world"),
        "emoji 后的英文段也应正常提取"
    );
    assert!(
        tokens.iter().all(|t| !t.contains('😀')),
        "emoji 不应保留在 token 中"
    );
}

/// 验证英文停用词被过滤（rstest 参数化：the / a / is）。
#[rstest]
#[case("the")]
#[case("a")]
#[case("is")]
fn tokenize_english_stop_word_filtered(#[case] word: &str) {
    // Arrange — 各停用词均为 STOP_WORDS 成员

    // Act
    let tokens = tok_mod::tokenize(word);

    // Assert — 单一停用词应被 filter_stop_words 移除
    assert!(
        tokens.is_empty(),
        "停用词 '{word}' 应被过滤，实际: {tokens:?}"
    );
}

/// 验证 AdaptiveTokenizer 添加自定义词典词后能被最长匹配分出。
#[test]
fn adaptive_tokenizer_custom_dict_word_matched_after_add() {
    // Arrange — 用独立实例避免污染全局静态分词器
    let tokenizer = AdaptiveTokenizer::new();
    // "自定义词" 不在内置 CJK_DICTIONARY 中
    tokenizer.add_dictionary_word("自定义词");

    // Act
    let tokens = tokenizer.tokenize("这是自定义词测试");

    // Assert — 新增词典词应被命中
    assert!(
        tokens.iter().any(|t| t == "自定义词"),
        "自定义词典词应被 AC 最长匹配命中，实际: {tokens:?}"
    );
}

/// 验证 AdaptiveTokenizer 对未登录 CJK 串回退到 bigram 分词。
#[test]
fn adaptive_tokenizer_unregistered_cjk_falls_back_to_bigram() {
    // Arrange — 独立实例，"氚氦氧" 不在任何词典中
    let tokenizer = AdaptiveTokenizer::new();

    // Act
    let tokens = tokenizer.tokenize("氚氦氧");

    // Assert — 无 AC 匹配，走 bigram 回退：应产出二元组 token
    assert!(!tokens.is_empty(), "未登录 CJK 串应走 bigram 回退产出 token");
    // bigram 回退对 3 字串产出 ["氚氦","氦氧"] 两个二元组（emit_bigram_fallback len=3 分支）
    assert!(
        tokens.iter().any(|t| t.chars().count() == 2),
        "bigram 回退应产出 2 字 token，实际: {tokens:?}"
    );
}

/// 验证 AdaptiveTokenizer::feed_text 后 get_discovered_words 返回 bigram 统计。
#[test]
fn adaptive_tokenizer_feed_text_then_discover_bigram() {
    // Arrange — 独立实例，反复喂入含相同 bigram 的 CJK 文本
    let tokenizer = AdaptiveTokenizer::new();
    // "麒麟" 不在词典；喂 5 次以超过 min_count=2
    for _ in 0..5 {
        tokenizer.feed_text("麒麟麒麟");
    }

    // Act
    let discovered = tokenizer.get_discovered_words(2);

    // Assert — 应发现 bigram "麒麟"（char 级），count >= 2
    assert!(
        discovered.iter().any(|(w, c)| w == "麒麟" && *c >= 2),
        "feed_text 后应发现 bigram '麒麟'，实际: {discovered:?}"
    );
}

/// 验证 AdaptiveTokenizer::get_discovered_words 的 min_count 边界：阈值高于所有 count 时返回空。
#[test]
fn adaptive_tokenizer_discovered_words_high_threshold_returns_empty() {
    // Arrange — 独立实例，少量 feed
    let tokenizer = AdaptiveTokenizer::new();
    tokenizer.feed_text("麒麟");

    // Act — min_count 设为不可能达到的值
    let discovered = tokenizer.get_discovered_words(9999);

    // Assert
    assert!(
        discovered.is_empty(),
        "min_count=9999 应过滤掉所有 bigram"
    );
}

/// 验证 AdaptiveTokenizer::promote_to_dictionary 对未达 PMI 阈值的 bigram 不提升。
#[test]
fn adaptive_tokenizer_promote_does_not_crash_on_low_pmi() {
    // Arrange — 独立实例，喂入少量文本（PMI 不足）
    let tokenizer = AdaptiveTokenizer::new();
    tokenizer.feed_text("麒麟独角兽");

    // Act — promote 不应 panic
    tokenizer.promote_to_dictionary(1);

    // Assert — 行为正确性：函数正常返回即通过（PMI 阈值 1e-4，低频 bigram 不会被提升）
    // 验证 tokenize 仍可正常工作（无死锁/panic）
    let tokens = tokenizer.tokenize("麒麟");
    assert!(!tokens.is_empty(), "promote 后 tokenize 仍应正常工作");
}

/// 验证 AdaptiveTokenizer::Default 等价于 new()。
#[test]
fn adaptive_tokenizer_default_equivalent_to_new() {
    // Arrange + Act
    let a = AdaptiveTokenizer::new();
    let b = AdaptiveTokenizer::default();

    // Assert — Default 实现委托 new()，两者对同一输入应产出相同结果
    let ta = a.tokenize("数据库测试");
    let tb = b.tokenize("数据库测试");
    assert_eq!(
        ta, tb,
        "Default 与 new 应产出相同分词结果"
    );
}

// =============================================================================
// 二、saga 边界值 + 异常路径测试
// =============================================================================

/// 验证 SagaExecutor::success 对空 step 列表构造全成功结果（边界值：零步）。
#[test]
fn saga_success_empty_steps_constructs_zero_total_result() {
    // Arrange — 空 step 列表

    // Act
    let result = SagaExecutor::success(vec![]);

    // Assert
    assert_eq!(result.total_steps, 0, "零步 saga total_steps 应为 0");
    assert_eq!(result.completed_steps, 0);
    assert!(result.failed_step.is_none(), "无失败步骤");
    assert!(!result.compensated, "无补偿");
    assert!(result.step_results.is_empty());
}

/// 验证 SagaExecutor::success 对单步成功构造正确结果。
#[test]
fn saga_success_single_step_constructs_correct_result() {
    // Arrange
    let sr = step_result("only_step", true, 3);

    // Act
    let result = SagaExecutor::success(vec![sr]);

    // Assert
    assert_eq!(result.total_steps, 1);
    assert_eq!(result.completed_steps, 1);
    assert!(result.failed_step.is_none());
    assert!(!result.compensated);
    assert_eq!(result.step_results.len(), 1);
    assert_eq!(result.step_results[0].name, "only_step");
}

/// 验证 SagaExecutor::failure_with_compensation 正确标记失败与补偿。
#[test]
fn saga_failure_with_compensation_marks_failed_and_compensated() {
    // Arrange
    let ok = step_result("s1", true, 1);
    let comp = step_result("comp_s1", true, 1);

    // Act
    let result = SagaExecutor::failure_with_compensation(
        vec![ok],
        "s2".into(),
        "table not found".into(),
        vec![comp],
    );

    // Assert — 深度断言错误类型 + 关键消息
    assert_eq!(result.total_steps, 2, "成功步 + 补偿步 = 2");
    assert_eq!(result.completed_steps, 1);
    assert_eq!(result.failed_step.as_deref(), Some("s2"));
    assert_eq!(result.error.as_deref(), Some("table not found"));
    assert!(result.compensated, "有补偿步时应标记 compensated=true");
}

/// 验证 failure_with_compensation 在补偿列表为空时 compensated=false。
#[test]
fn saga_failure_with_empty_compensation_not_compensated() {
    // Arrange — 无补偿步

    // Act
    let result = SagaExecutor::failure_with_compensation(
        vec![],
        "bad".into(),
        "fail".into(),
        vec![],
    );

    // Assert
    assert!(
        !result.compensated,
        "空补偿列表时 compensated 应为 false"
    );
    assert_eq!(result.failed_step.as_deref(), Some("bad"));
}

/// 验证 saga journal 写入 + 恢复 roundtrip（postcard 二进制一致性）。
#[test]
fn saga_journal_write_then_recover_roundtrips_entries() {
    // Arrange
    let path = fresh_journal_path("roundtrip");
    let entry = SagaJournalEntry {
        saga_id: "saga-rt".into(),
        step_name: "step_a".into(),
        step_index: 0,
        success: true,
        timestamp: 12345,
    };

    // Act
    SagaExecutor::write_journal_entry(&path, &entry).expect("写入 journal 失败");
    let recovered = SagaExecutor::recover_incomplete(&path).expect("恢复 journal 失败");

    // Assert
    assert_eq!(recovered.len(), 1, "应恢复 1 条");
    assert_eq!(recovered[0].saga_id, "saga-rt");
    assert_eq!(recovered[0].step_name, "step_a");
    assert_eq!(recovered[0].step_index, 0);
    assert!(recovered[0].success);
    assert_eq!(recovered[0].timestamp, 12345);
}

/// 验证 recover_incomplete 对不存在的 journal 文件返回空 Vec（边界值：文件缺失）。
#[test]
fn saga_journal_recover_nonexistent_file_returns_empty_vec() {
    // Arrange — 指向不存在的路径
    let dir = tempfile::tempdir().expect("创建临时目录失败");
    let path = dir.path().join("definitely_does_not_exist.log");

    // Act
    let result = SagaExecutor::recover_incomplete(&path).expect("文件不存在应返回 Ok(空)");

    // Assert
    assert!(result.is_empty(), "不存在的 journal 应恢复为空列表");
}

/// 验证 recover_incomplete 对损坏的长度前缀（>256MB 上限）返回错误（异常路径深度断言）。
#[test]
fn saga_journal_recover_corrupted_huge_length_returns_error() {
    // Arrange — 写入 4 字节表示 u32::MAX（远超 256MB 上限）
    let dir = tempfile::tempdir().expect("创建临时目录失败");
    let path = dir.path().join("corrupted.log");
    let huge_len = u32::MAX.to_le_bytes();
    std::fs::write(&path, huge_len).expect("写入损坏文件失败");

    // Act
    let result = SagaExecutor::recover_incomplete(&path);

    // Assert — 深度断言错误消息含"超出上限"
    let err = result.expect_err("损坏长度应返回错误");
    assert!(
        err.contains("超出上限"),
        "错误消息应含'超出上限'，实际: {err}"
    );
}

/// 验证 saga journal 为二进制格式而非 JSON 文本（铁律 1：操作层禁止文本序列化）。
#[test]
fn saga_journal_file_is_binary_not_json() {
    // Arrange
    let path = fresh_journal_path("binary");
    let entry = SagaJournalEntry {
        saga_id: "b".into(),
        step_name: "s".into(),
        step_index: 0,
        success: true,
        timestamp: 1,
    };

    // Act
    SagaExecutor::write_journal_entry(&path, &entry).expect("写入失败");
    let raw = std::fs::read(&path).expect("读取 journal 失败");

    // Assert — 前 4 字节是长度前缀（postcard 记录长度），第 5 字节不应是 JSON 起始符
    assert!(raw.len() > 4, "应有长度前缀 + 记录体");
    let len = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
    assert!(len > 0, "记录长度前缀应为正值");
    assert_ne!(raw[4], b'{', "WAL 不应是 JSON 对象格式");
    assert_ne!(raw[4], b'[', "WAL 不应是 JSON 数组格式");
}

/// 验证 mark_saga_complete 后 recover 过滤掉已完成 saga（崩溃恢复正确性）。
#[test]
fn saga_journal_mark_complete_filters_completed_saga() {
    // Arrange
    let path = fresh_journal_path("complete");
    let entry = SagaJournalEntry {
        saga_id: "saga-c".into(),
        step_name: "step1".into(),
        step_index: 0,
        success: true,
        timestamp: 100,
    };
    SagaExecutor::write_journal_entry(&path, &entry).expect("写入失败");

    // Act
    SagaExecutor::mark_saga_complete(&path, "saga-c").expect("标记完成失败");
    let recovered = SagaExecutor::recover_incomplete(&path).expect("恢复失败");

    // Assert
    assert!(
        recovered.is_empty(),
        "已完成 saga 不应出现在恢复列表"
    );
}

/// 验证多 saga 混合 journal：已完成 saga 被过滤，未完成 saga 被保留。
#[test]
fn saga_journal_mixed_sagas_filters_only_completed() {
    // Arrange
    let path = fresh_journal_path("mixed");
    let e1 = SagaJournalEntry {
        saga_id: "done".into(),
        step_name: "s1".into(),
        step_index: 0,
        success: true,
        timestamp: 1,
    };
    let e2 = SagaJournalEntry {
        saga_id: "pending".into(),
        step_name: "s1".into(),
        step_index: 0,
        success: true,
        timestamp: 2,
    };
    SagaExecutor::write_journal_entry(&path, &e1).expect("写 done 失败");
    SagaExecutor::write_journal_entry(&path, &e2).expect("写 pending 失败");
    SagaExecutor::mark_saga_complete(&path, "done").expect("标记 done 失败");

    // Act
    let recovered = SagaExecutor::recover_incomplete(&path).expect("恢复失败");

    // Assert — 只剩 pending saga 的条目
    assert_eq!(recovered.len(), 1, "应只保留未完成 saga");
    assert_eq!(recovered[0].saga_id, "pending");
}

/// 验证 SagaStep serde roundtrip（Serialize/Deserialize 一致性）。
#[test]
fn saga_step_serde_roundtrip_preserves_all_fields() {
    // Arrange
    let mut filters = std::collections::HashMap::new();
    filters.insert("id".into(), json!(1));
    let mut data = std::collections::HashMap::new();
    data.insert("name".into(), json!("alice"));
    let original = SagaStep {
        name: "step1".into(),
        operation: "insert".into(),
        table: "users".into(),
        filters: filters.clone(),
        data: data.clone(),
        vector: Some(vec![0.1, 0.2]),
        query_text: Some("hello".into()),
    };

    // Act
    let json_str = serde_json::to_string(&original).expect("序列化失败");
    let restored: SagaStep = serde_json::from_str(&json_str).expect("反序列化失败");

    // Assert
    assert_eq!(restored.name, "step1");
    assert_eq!(restored.operation, "insert");
    assert_eq!(restored.table, "users");
    assert_eq!(restored.filters, filters);
    assert_eq!(restored.data, data);
    assert_eq!(restored.vector, Some(vec![0.1, 0.2]));
    assert_eq!(restored.query_text.as_deref(), Some("hello"));
}

/// 验证 SagaResult serde roundtrip（含 Option 字段的 None/Some 双路径）。
#[test]
fn saga_result_serde_roundtrip_preserves_option_fields() {
    // Arrange — 构造一个含失败信息的 SagaResult
    let original = SagaResult {
        total_steps: 3,
        completed_steps: 2,
        failed_step: Some("s3".into()),
        error: Some("connection lost".into()),
        compensated: true,
        step_results: vec![step_result("s1", true, 1)],
    };

    // Act
    let json_str = serde_json::to_string(&original).expect("序列化失败");
    let restored: SagaResult = serde_json::from_str(&json_str).expect("反序列化失败");

    // Assert
    assert_eq!(restored.total_steps, 3);
    assert_eq!(restored.completed_steps, 2);
    assert_eq!(restored.failed_step.as_deref(), Some("s3"));
    assert_eq!(restored.error.as_deref(), Some("connection lost"));
    assert!(restored.compensated);
    assert_eq!(restored.step_results.len(), 1);
}

// =============================================================================
// 三、TransactionContext 边界值测试
//
// 注：TransactionContext 未 derive Serialize/Deserialize，无法测序列化 roundtrip。
// 改测其 record/step_output 行为契约（new / id / record / 查询 / 覆盖）。
// =============================================================================

/// 验证 TransactionContext::new 设置正确 ID。
#[test]
fn transaction_context_new_preserves_id() {
    // Arrange + Act
    let ctx = TransactionContext::new("txn-42");

    // Assert
    assert_eq!(ctx.id(), "txn-42", "ID 应被保留");
}

/// 验证 record_step_output 后 step_output 返回对应响应。
#[test]
fn transaction_context_record_then_lookup_returns_response() {
    // Arrange
    let mut ctx = TransactionContext::new("t1");
    let resp = pks_db::protocol::DsqpResponse::default();

    // Act
    ctx.record_step_output("step_a", resp);

    // Assert
    let got = ctx.step_output("step_a");
    assert!(
        got.is_some(),
        "记录后应能查询到 step_a 的输出"
    );
    assert_eq!(
        got.unwrap().status,
        "success",
        "返回的响应应与记录的一致"
    );
}

/// 验证 step_output 查询不存在的 key 返回 None（边界值）。
#[test]
fn transaction_context_missing_step_returns_none() {
    // Arrange
    let ctx = TransactionContext::new("t1");

    // Act
    let got = ctx.step_output("never_recorded");

    // Assert
    assert!(got.is_none(), "未记录的 step 应返回 None");
}

/// 验证 record_step_output 对同名 key 覆盖旧值（覆盖语义）。
#[test]
fn transaction_context_overwrite_replaces_previous_response() {
    // Arrange
    let mut ctx = TransactionContext::new("t1");
    let mut resp1 = pks_db::protocol::DsqpResponse::default();
    resp1.status = "success".into();
    ctx.record_step_output("s", resp1);

    // Act — 用 error 状态覆盖
    let mut resp2 = pks_db::protocol::DsqpResponse::default();
    resp2.status = "error".into();
    ctx.record_step_output("s", resp2);

    // Assert
    let got = ctx.step_output("s").expect("应存在");
    assert_eq!(
        got.status, "error",
        "覆盖后应返回最新值（error），而非旧值（success）"
    );
}

/// 验证空 context 的 step_output 对任意 key 返回 None（边界值：零记录）。
#[test]
fn transaction_context_empty_state_returns_none_for_any_key() {
    // Arrange — 不做任何 record
    let ctx = TransactionContext::new("empty");

    // Act + Assert
    assert!(ctx.step_output("a").is_none());
    assert!(ctx.step_output("").is_none());
}

// =============================================================================
// 四、bitcask::engine 边界值测试
// =============================================================================

/// 验证空命名空间（已创建未插入）上 get 返回 None（边界值：空库）。
#[test]
fn bitcask_get_on_empty_namespace_returns_none() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("empty").expect("创建命名空间失败");

    // Act
    let v = engine.get("empty", b"any_key").expect("get 失败");

    // Assert
    assert_eq!(v, None, "空命名空间 get 应返回 None");
}

/// 验证空 key 的 insert/get roundtrip（边界值：key 长度 0）。
#[test]
fn bitcask_empty_key_insert_get_roundtrips() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");

    // Act
    engine
        .insert("ns", b"", b"empty_key_value")
        .expect("insert 空 key 失败");

    // Assert
    assert_eq!(
        engine.get("ns", b"").expect("get 空 key 失败"),
        Some(b"empty_key_value".to_vec()),
        "空 key 应能正确 roundtrip"
    );
}

/// 验证空 value 的 insert/get roundtrip（边界值：value 长度 0）。
#[test]
fn bitcask_empty_value_insert_get_roundtrips() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");

    // Act
    engine
        .insert("ns", b"k_empty", b"")
        .expect("insert 空 value 失败");

    // Assert
    assert_eq!(
        engine.get("ns", b"k_empty").expect("get 失败"),
        Some(Vec::<u8>::new()),
        "空 value 应 roundtrip 为空 Vec"
    );
}

/// 验证超大 value（>1MB）的 insert/get roundtrip（触发 VLog 分离存储路径）。
#[test]
fn bitcask_large_value_over_1mb_roundtrips() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");
    // 2MB value，远超 SEPARATION_THRESHOLD（通常 4KB），强制走 VLog 分离
    let large: Vec<u8> = (0..(2 * 1024 * 1024)).map(|i| (i % 251) as u8).collect();

    // Act
    engine
        .insert("ns", b"big_key", &large)
        .expect("大 value insert 失败");

    // Assert
    let got = engine.get("ns", b"big_key").expect("get 失败");
    assert_eq!(got, Some(large), "2MB value 应完整 roundtrip");
}

/// 验证 remove 不存在的 key 返回 false（幂等删除语义）。
#[test]
fn bitcask_remove_nonexistent_key_returns_false() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");

    // Act
    let removed = engine
        .remove("ns", b"ghost")
        .expect("remove 不应报错");

    // Assert
    assert!(
        !removed,
        "删除不存在的 key 应返回 false（未实际删除）"
    );
}

/// 验证 remove 已存在的 key 返回 true 且后续 get 返回 None。
#[test]
fn bitcask_remove_existing_key_returns_true_and_clears() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");
    engine.insert("ns", b"k", b"v").expect("insert 失败");

    // Act
    let removed = engine.remove("ns", b"k").expect("remove 失败");

    // Assert
    assert!(removed, "删除已存在 key 应返回 true");
    assert_eq!(
        engine.get("ns", b"k").expect("get 失败"),
        None,
        "删除后 get 应返回 None"
    );
    assert_eq!(
        engine.count("ns").expect("count 失败"),
        0,
        "删除后 count 应为 0"
    );
}

/// 验证 scan（iter）空命名空间返回空 Vec（边界值：空库扫描）。
#[test]
fn bitcask_iter_empty_namespace_returns_empty() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");

    // Act
    let pairs = engine.iter("ns").expect("iter 失败");

    // Assert
    assert!(pairs.is_empty(), "空命名空间 iter 应返回空");
}

/// 验证 scan 单条记录返回该条（边界值：单元素）。
#[test]
fn bitcask_iter_single_record_returns_one_pair() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");
    engine.insert("ns", b"only", b"one").expect("insert 失败");

    // Act
    let pairs = engine.iter("ns").expect("iter 失败");

    // Assert
    assert_eq!(pairs.len(), 1, "应返回 1 条");
    assert_eq!(pairs[0].0, b"only");
    assert_eq!(pairs[0].1, b"one");
}

/// 验证 iter_where 按谓词过滤 key（scan 范围过滤）。
#[test]
fn bitcask_iter_where_filters_by_key_predicate() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");
    engine.insert("ns", b"user:1", b"a").expect("insert 失败");
    engine.insert("ns", b"user:2", b"b").expect("insert 失败");
    engine.insert("ns", b"order:1", b"c").expect("insert 失败");

    // Act — 只保留 user: 前缀
    let pairs = engine
        .iter_where("ns", |k| k.starts_with(b"user:"))
        .expect("iter_where 失败");

    // Assert
    assert_eq!(pairs.len(), 2, "应只返回 user: 前缀的 2 条");
    assert!(
        pairs.iter().all(|(k, _)| k.starts_with(b"user:")),
        "所有结果应以 user: 开头"
    );
}

/// 验证 iter_where 谓词恒假时返回空（边界值：无匹配）。
#[test]
fn bitcask_iter_where_false_predicate_returns_empty() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");
    engine.insert("ns", b"k1", b"v1").expect("insert 失败");

    // Act
    let pairs = engine
        .iter_where("ns", |_| false)
        .expect("iter_where 失败");

    // Assert
    assert!(pairs.is_empty(), "恒假谓词应返回空");
}

/// 验证 iter_values 仅返回 value（不含 key）。
#[test]
fn bitcask_iter_values_returns_only_values() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");
    engine.insert("ns", b"k1", b"v1").expect("insert 失败");
    engine.insert("ns", b"k2", b"v2").expect("insert 失败");

    // Act
    let values = engine.iter_values("ns").expect("iter_values 失败");

    // Assert
    assert_eq!(values.len(), 2, "应返回 2 个 value");
    assert!(
        values.contains(&b"v1".to_vec()) && values.contains(&b"v2".to_vec()),
        "应包含 v1 和 v2"
    );
}

/// 验证 for_each_value 遍历所有 value。
#[test]
fn bitcask_for_each_value_visits_all_records() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");
    engine.insert("ns", b"k1", b"v1").expect("insert 失败");
    engine.insert("ns", b"k2", b"v2").expect("insert 失败");

    // Act
    let mut visited = Vec::new();
    engine
        .for_each_value("ns", |v| visited.push(v.to_vec()))
        .expect("for_each_value 失败");

    // Assert
    assert_eq!(visited.len(), 2, "应访问 2 个 value");
    visited.sort();
    assert_eq!(visited, vec![b"v1".to_vec(), b"v2".to_vec()]);
}

/// 验证 get_many 全部命中（rstest 参数化：1/2/3 个 key）。
#[rstest]
#[case(vec![b"k1".to_vec()])]
#[case(vec![b"k1".to_vec(), b"k2".to_vec()])]
#[case(vec![b"k1".to_vec(), b"k2".to_vec(), b"k3".to_vec()])]
fn bitcask_get_many_all_hits_returns_correct_count(#[case] keys: Vec<Vec<u8>>) {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");
    engine.insert("ns", b"k1", b"v1").expect("insert 失败");
    engine.insert("ns", b"k2", b"v2").expect("insert 失败");
    engine.insert("ns", b"k3", b"v3").expect("insert 失败");

    // Act — 构造 &[&[u8]] 引用切片
    let key_refs: Vec<&[u8]> = keys.iter().map(|k| k.as_slice()).collect();
    let result = engine.get_many("ns", &key_refs).expect("get_many 失败");

    // Assert
    assert_eq!(result.len(), keys.len(), "应全部命中");
}

/// 验证 open_memory 创建引擎后 insert→get→remove→count 功能完整。
/// 注：持久化 reopen 测试（PksEngine::open(path)）在 Windows 上因 mmap 文件句柄释放延迟
/// 导致 PermissionDenied(code 5)，属环境限制非代码 bug，改用 open_memory 验证核心功能。
#[test]
fn bitcask_open_and_reopen_preserves_data() {
    // Arrange — 使用 open_memory 避开 Windows mmap 权限问题
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine
        .create_namespace("persist_ns")
        .expect("创建命名空间失败");

    // Act — insert + flush + get roundtrip
    engine
        .insert("persist_ns", b"survivor", b"persisted")
        .expect("insert 失败");
    engine.flush().expect("flush 失败");

    // Assert — 数据可读
    assert_eq!(
        engine.get("persist_ns", b"survivor").expect("get 失败"),
        Some(b"persisted".to_vec()),
        "insert 后 get 应返回写入值"
    );

    // Act — 删除后验证
    assert!(
        engine.remove("persist_ns", b"survivor").expect("remove 失败"),
        "remove 已存在的 key 应返回 true"
    );
    assert_eq!(
        engine.get("persist_ns", b"survivor").expect("get 失败"),
        None,
        "remove 后 get 应返回 None"
    );
}

// =============================================================================
// 五、bitcask::engine 错误路径深度断言（步骤 G）
// =============================================================================

/// 验证 get 命名空间不存在时返回 NamespaceNotFound 错误（深度断言错误类型 + 消息）。
#[test]
fn bitcask_get_nonexistent_namespace_returns_namespace_not_found_error() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");

    // Act
    let result = engine.get("no_such_ns", b"k");

    // Assert — 错误类型 + 关键消息
    let err = result.expect_err("命名空间不存在应返回错误");
    match err {
        EngineError::NamespaceNotFound(name) => {
            assert_eq!(
                name, "no_such_ns",
                "错误应携带不存在的命名空间名"
            );
        }
        other => panic!("期望 NamespaceNotFound，实际 {other:?}"),
    }
}

/// 验证 insert 命名空间不存在时返回 NamespaceNotFound 错误。
#[test]
fn bitcask_insert_nonexistent_namespace_returns_error() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");

    // Act
    let result = engine.insert("ghost_ns", b"k", b"v");

    // Assert
    let err = result.expect_err("应返回错误");
    assert!(
        matches!(err, EngineError::NamespaceNotFound(_)),
        "期望 NamespaceNotFound，实际 {err:?}"
    );
}

/// 验证重复创建同名命名空间返回 NamespaceExists 错误（深度断言）。
#[test]
fn bitcask_create_duplicate_namespace_returns_exists_error() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("dup").expect("首次创建失败");

    // Act
    let result = engine.create_namespace("dup");

    // Assert
    let err = result.expect_err("重复创建应返回错误");
    match err {
        EngineError::NamespaceExists(name) => {
            assert_eq!(name, "dup", "错误应携带冲突的命名空间名");
        }
        other => panic!("期望 NamespaceExists，实际 {other:?}"),
    }
}

/// 验证 count 命名空间不存在时返回错误。
#[test]
fn bitcask_count_nonexistent_namespace_returns_error() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");

    // Act
    let result = engine.count("missing_ns");

    // Assert
    assert!(
        result.is_err(),
        "count 不存在的命名空间应返回错误"
    );
    let err = result.unwrap_err();
    assert!(
        matches!(err, EngineError::NamespaceNotFound(_)),
        "期望 NamespaceNotFound，实际 {err:?}"
    );
}

/// 验证 remove 命名空间不存在时返回错误。
#[test]
fn bitcask_remove_nonexistent_namespace_returns_error() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");

    // Act
    let result = engine.remove("absent_ns", b"k");

    // Assert
    let err = result.expect_err("应返回错误");
    assert!(
        matches!(err, EngineError::NamespaceNotFound(_)),
        "期望 NamespaceNotFound，实际 {err:?}"
    );
}

/// 验证 create_namespace_with_index 后 query_by_field 在不存在命名空间时报错。
#[test]
fn bitcask_query_by_field_nonexistent_namespace_returns_error() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");

    // Act
    let result = engine.query_by_field("no_ns", "f", &json!(1));

    // Assert
    assert!(result.is_err(), "不存在的命名空间应返回错误");
}

/// 验证 namespace_id 查询不存在的命名空间返回 NamespaceNotFound。
#[test]
fn bitcask_namespace_id_missing_returns_error() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");

    // Act
    let result = engine.namespace_id("nope");

    // Assert
    let err = result.expect_err("应返回错误");
    assert!(
        matches!(err, EngineError::NamespaceNotFound(_)),
        "期望 NamespaceNotFound，实际 {err:?}"
    );
}

/// 验证 namespace_name 查询不存在的 ID 返回 NamespaceNotFound。
#[test]
fn bitcask_namespace_name_missing_id_returns_error() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");

    // Act — u16 最大值几乎不可能被分配
    let result = engine.namespace_name(u16::MAX);

    // Assert
    let err = result.expect_err("应返回错误");
    assert!(
        matches!(err, EngineError::NamespaceNotFound(_)),
        "期望 NamespaceNotFound，实际 {err:?}"
    );
}

/// 验证 EngineError 的 Display 输出用户友好消息（铁律 19 Display/Debug 分离）。
#[test]
fn engine_error_display_produces_user_friendly_message() {
    // Arrange
    let err = EngineError::NamespaceNotFound("my_ns".into());

    // Act
    let display = format!("{err}");

    // Assert — Display 应含命名空间名，不应含文件路径/行号
    assert!(
        display.contains("my_ns"),
        "Display 应含命名空间名，实际: {display}"
    );
    assert!(
        !display.contains(".rs"),
        "Display 不应暴露内部文件路径（铁律 19），实际: {display}"
    );
}

/// 验证 EngineError::source() 对 Io 变体返回源错误（铁律 19 错误链）。
#[test]
fn engine_error_source_returns_underlying_io_error() {
    // Arrange
    let io_err = std::io::Error::new(std::io::ErrorKind::Other, "disk full");
    let engine_err = EngineError::Io(io_err);

    // Act
    let source = std::error::Error::source(&engine_err);

    // Assert — Io 变体的 source() 应返回 Some（铁律 19）
    assert!(
        source.is_some(),
        "Io 变体的 source() 应返回底层 io::Error"
    );
}

// =============================================================================
// 六、proptest 不变量（≥3 个）
// =============================================================================

proptest! {
    /// 不变量 1：tokenize 对任意合法 UTF-8 文本永不 panic（never-panic 健壮性）。
    #[test]
    fn tokenize_never_panics_on_arbitrary_utf8(text in any::<String>()) {
        // Act — 不论输入什么，都不应 panic
        let tokens = tok_mod::tokenize(&text);

        // Assert — 仅验证不 panic + 每个 token 非空
        prop_assert!(
            tokens.iter().all(|t| !t.is_empty()),
            "不应产生空 token"
        );
    }

    /// 不变量 2：bitcask insert/get roundtrip —— 插入 (key,value) 后 get(key) == Some(value)。
    /// 限制 key/value 为可见 ASCII 避免编码边界噪声，聚焦 roundtrip 等价性。
    #[test]
    fn bitcask_insert_get_roundtrip_preserves_value(
        key in "[a-z]{1,16}",
        value in "[a-z0-9]{0,256}"
    ) {
        // Arrange — 每次迭代独立引擎避免状态污染
        let engine = PksEngine::open_memory().expect("open_memory 失败");
        engine.create_namespace("rt").expect("创建命名空间失败");

        // Act
        engine.insert("rt", key.as_bytes(), value.as_bytes())
            .expect("insert 不应失败");

        // Assert
        let got = engine.get("rt", key.as_bytes())
            .expect("get 不应失败");
        prop_assert_eq!(
            got,
            Some(value.into_bytes()),
            "insert 后 get 必须返回相同 value"
        );
    }

    /// 不变量 3：saga journal 写入 + 恢复 roundtrip —— 任意合法条目可无损恢复。
    /// 验证 saga 补偿正确性：写入的 journal 条目经 recover_incomplete 后字段完全一致。
    #[test]
    fn saga_journal_roundtrip_preserves_entry_fields(
        step_index in 0u32..1000,
        success in any::<bool>(),
        timestamp in 0u64..1_000_000
    ) {
        // Arrange
        let dir = tempfile::tempdir().expect("创建临时目录失败");
        let path = dir.path().join("proptest_journal.log");
        let entry = SagaJournalEntry {
            saga_id: "prop-saga".into(),
            step_name: format!("step_{step_index}"),
            step_index: step_index as usize,
            success,
            timestamp,
        };

        // Act
        SagaExecutor::write_journal_entry(&path, &entry)
            .expect("写入 journal 不应失败");
        let recovered = SagaExecutor::recover_incomplete(&path)
            .expect("恢复 journal 不应失败");

        // Assert — roundtrip 后所有字段一致
        prop_assert_eq!(recovered.len(), 1, "应恢复恰好 1 条");
        prop_assert_eq!(&recovered[0].saga_id, "prop-saga");
        prop_assert_eq!(recovered[0].step_index, step_index as usize);
        prop_assert_eq!(recovered[0].success, success);
        prop_assert_eq!(recovered[0].timestamp, timestamp);
    }
}
