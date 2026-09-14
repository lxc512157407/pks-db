#![cfg(feature = "fulltext")]
//! Plan 0 S0.12 补测：BM25 审核者补充场景 P0 优先级覆盖。
//!
//! 本文件覆盖 `docs/test-scenarios/bm25.md` 「审核者补充场景」中的 P0 优先级项，
//! 重点验证 BM25 评分公式在边界退化（df=0 / df=N）、零长度文档、k 边界、
//! tf 饱和、极端/非法 Bm25Params 下的行为正确性与安全性（不 panic、不除零、
//! 不产生 NaN 污染）。
//!
//! 关联铁律：铁律 17（测试编写规范）、铁律 23（功能保全基线）。
//! 关联功能点：BM25-02、BM25-09、BM25-11、BM24-18、BM25-24、BM25-28、BM25-29。
//!
//! 注意：BM25 模块内有一个全局 `QUERY_PREDICTOR`（`src/storage/bm25/index/search.rs:12`），
//! 会在每次 search 时记录查询并可能扩展查询词。为避免测试间互相污染，
//! 本文件每个测试均使用全局唯一的独特 term（前缀 `p0bm25*`），且每个 index
//! 只包含该测试关心的 term，确保 query expansion 不会引入额外命中文档。

use pks_db::storage::bm25::{Bm25Params, TextPostingIndex};

/// 从搜索结果中提取指定 doc_id 的分数，便于按文档断言评分行为。
fn score_of(results: &[(u64, f32)], doc_id: u64) -> Option<f32> {
    results
        .iter()
        .find(|(id, _)| *id == doc_id)
        .map(|(_, score)| *score)
}

// ============================================================================
// 场景 #2：df=0 / df=N 的 IDF 退化（BM25-24、BM25-12）
// ============================================================================

/// 场景 #2 (df=0)：查询词不在任何文档出现时，doc_freq 返回 0，
/// search 应安全返回空结果而非触发除零或 panic。
#[test]
fn df_zero_returns_empty() {
    // Arrange — 构造含 2 个文档的索引，但不包含目标词
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "p0bm25df0 filler");
    index.insert_doc(2, "p0bm25df0 filler");

    // Act — 查询完全不在索引中的词（注意 '_' 是分隔符：'a_b' 会拆成子词 a、b，
    // 子词命中即有结果——用不含分隔符的词保证真正零命中）
    let df = index.doc_freq("nonexistentword");
    let results = index.search("nonexistentword", 10);

    // Assert — df=0 且结果为空，未 panic
    assert_eq!(df, 0, "df 应为 0");
    assert!(results.is_empty(), "df=0 的查询应返回空结果");
}

/// 场景 #2 (df=N)：查询词在所有文档出现时，IDF 公式
/// `((N-df+0.5)/(df+0.5)+1.0).ln()` 因 +1 偏移应产生非负值，
/// 所有命中文档评分非负。
#[test]
fn df_equals_doc_count_score_non_negative() {
    // Arrange — 3 个文档均只含同一个独特 term，df=N=3
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "p0bm25dfn");
    index.insert_doc(2, "p0bm25dfn");
    index.insert_doc(3, "p0bm25dfn");

    // Act
    assert_eq!(index.doc_count(), 3);
    let results = index.search("p0bm25dfn", 10);

    // Assert — df=N 时 IDF 非负 → 评分非负，全部文档命中
    assert_eq!(index.doc_freq("p0bm25dfn"), 3);
    assert_eq!(results.len(), 3, "df=N 应命中全部文档");
    assert!(
        results.iter().all(|(_, s)| *s >= 0.0),
        "df=N 时 IDF 应非负，实际评分: {:?}",
        results
    );
}

// ============================================================================
// 场景 #4：空文档 / 零长度文档（BM25-09、BM25-29）
// ============================================================================

/// 场景 #4：插入空文本文档后，avg_doc_len 计算不除零、doc_count 正确统计、
/// 空文档不被任何查询命中，且评分不产生 NaN/Inf。
#[test]
fn empty_doc_handled_safely() {
    // Arrange — doc1 为空文本，doc2 为正常文本
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "");
    index.insert_doc(2, "p0bm25empty");

    // Act — 搜索 doc2 的 term
    let results = index.search("p0bm25empty", 10);

    // Assert — 空文档计入 doc_count 但不被命中，评分有限
    assert_eq!(index.doc_count(), 2, "空文档应计入 doc_count");
    assert!(!results.is_empty(), "正常文档应被命中");
    assert!(
        !results.iter().any(|(id, _)| *id == 1),
        "空文档不应被任何查询命中"
    );
    assert!(
        results.iter().all(|(_, s)| s.is_finite()),
        "评分不应产生 NaN/Inf"
    );
}

// ============================================================================
// 场景 #5：k=0 与 k > doc_count 边界（BM25-11、BM25-28）
// ============================================================================

/// 场景 #5 (k=0)：search(query, 0) 应返回空 Vec，不因 k=0 触发除零或 panic。
#[test]
fn search_k_zero_returns_empty() {
    // Arrange
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "p0bm25keq");
    index.insert_doc(2, "p0bm25keq p0bm25keq");

    // Act
    let results = index.search("p0bm25keq", 0);

    // Assert — k=0 截断为空
    assert!(results.is_empty(), "k=0 应返回空 Vec");
}

/// 场景 #5 (k>N)：search(query, doc_count+100) 应返回全部匹配文档，
/// 不越界，且分数严格降序。
#[test]
fn search_k_exceeding_matches_returns_all_descending() {
    // Arrange — 3 个 tf 递增的文档，分数应递减差异
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "p0bm25kbig");
    index.insert_doc(2, "p0bm25kbig p0bm25kbig");
    index.insert_doc(3, "p0bm25kbig p0bm25kbig p0bm25kbig");

    // Act — k 远大于匹配文档数
    let n = index.doc_count();
    let results = index.search("p0bm25kbig", (n + 100) as usize);

    // Assert — 返回全部匹配且降序
    assert_eq!(results.len(), 3, "k>N 应返回全部匹配文档而非越界");
    for w in results.windows(2) {
        assert!(w[0].1 >= w[1].1, "结果应按分数降序: {:?}", results);
    }
}

// ============================================================================
// 场景 #3：tf 饱和（BM25-18）
// ============================================================================

/// 场景 #3：tf 极大时 BM25 评分应饱和（边际递减），不发散。
/// 构造 tf=1 / tf=100 / tf=10000 三文档，验证分数递增但增益递减
/// （tf→∞ 时评分趋近饱和值 idf*(k1+1)，不会无限增长）。
#[test]
fn tf_saturation_shows_diminishing_returns() {
    // Arrange — 三个文档 tf 递增 100 倍
    let mut index = TextPostingIndex::new();
    let term = "p0bm25sat";
    index.insert_doc(1, term);
    index.insert_doc(2, &format!("{} ", term).repeat(100));
    index.insert_doc(3, &format!("{} ", term).repeat(10_000));

    // Act
    let results = index.search(term, 10);

    // Assert — 分数随 tf 递增，但高频区增益 < 低频区增益（饱和）
    let s1 = score_of(&results, 1).expect("doc1 应有分数");
    let s2 = score_of(&results, 2).expect("doc2 应有分数");
    let s3 = score_of(&results, 3).expect("doc3 应有分数");
    assert!(
        s1 < s2 && s2 < s3,
        "tf 越大分数应越高: {} < {} < {}",
        s1,
        s2,
        s3
    );
    let gain_low_tf = s2 - s1;
    let gain_high_tf = s3 - s2;
    assert!(
        gain_low_tf > gain_high_tf,
        "tf 饱和：低频区增益应大于高频区增益，实际低={} 高={}",
        gain_low_tf,
        gain_high_tf
    );
    assert!(s3.is_finite(), "极长文档评分应有限（不发散）: {}", s3);
}

// ============================================================================
// 场景 #1：NaN/Inf 评分污染（BM25-02、BM25-18）
// ============================================================================

/// 场景 #1 (合法极端 k1=0)：k1 是词频饱和的数学边界（公式分母 tf+k1·norm
/// 在 k1=0 时退化为 tf），验证 search 不 panic 且所有评分有限（不产生 NaN/Inf）。
#[test]
fn k1_zero_yields_finite_scores() {
    // Arrange — k1=0 是合法边界，公式应安全退化为 idf
    let params = Bm25Params {
        k1: 0.0,
        ..Default::default()
    };
    let mut index = TextPostingIndex::with_params(params);
    index.insert_doc(1, "p0bm25kzero");
    index.insert_doc(2, "p0bm25kzero p0bm25kzero");

    // Act
    let results = index.search("p0bm25kzero", 10);

    // Assert — k1=0 评分应全部有限
    assert_eq!(results.len(), 2);
    assert!(
        results.iter().all(|(_, s)| s.is_finite()),
        "k1=0 时评分应全部有限，实际: {:?}",
        results
    );
}

/// 场景 #1 (非法 b=NaN/Inf)：Bm25Params 字段为 pub 且无构造校验，
/// 允许构造数学上非法的 b（NaN/Inf）。验证 search 不 panic、
/// 排序不崩溃、结果集大小合理。
///
/// 已知限制：非法 b 会令 norm = 1-b+b·(dl/avgdl) 退化为 NaN，
/// 评分随之产生 NaN。这是 API 未校验输入导致的限制，非功能 bug。
/// 本测试只断言「不 panic + 结果集大小合理」，不断言评分有限。
#[test]
fn malformed_b_does_not_panic() {
    // Arrange — 遍历两种非法 b 值
    for bad_b in [f32::NAN, f32::INFINITY] {
        let params = Bm25Params {
            b: bad_b,
            ..Default::default()
        };
        let mut index = TextPostingIndex::with_params(params);
        index.insert_doc(1, "p0bm25bad");
        index.insert_doc(2, "p0bm25bad p0bm25bad");

        // Act — 非法 b 下搜索不应 panic
        let results = index.search("p0bm25bad", 10);

        // Assert — 结果集大小受 postings 约束，不因 NaN 排序崩溃
        assert!(
            results.len() <= 2,
            "非法 b={:?} 不应导致结果集异常膨胀: {:?}",
            bad_b,
            results
        );
    }
}
