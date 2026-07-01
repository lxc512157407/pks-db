//! 向量索引、分词器、BM25 全文检索、近似查询的边界值与异常值测试
//!
//! 本文件专注于边界值和异常值场景，覆盖以下模块：
//! - HNSW insert/search 的维度边界、空图、k/ef 边界、重复插入
//! - distance 计算的空向量、零向量、NaN/Infinity 传播、单元素向量
//! - tokenizer adaptive 的空字符串、标点、超长文本、中英混合、重复 token
//! - aho_corasick 经由 AdaptiveTokenizer 间接测试（词典匹配/无匹配）
//! - BM25 index/search 的空文档、空查询、k1/b 边界、IDF 边界
//! - RRF 融合的空列表、单结果、k 边界
//! - approximate_query sampling 的空总体、采样率边界、样本数超限

use pks_db::storage::approximate_query::{
    approx_avg, approx_count, approx_count_distinct, approx_sum, ApproxParams, SamplingStrategy,
    calculate_sample_size, uniform_sample,
};
use pks_db::storage::bm25::{
    auto_select_mode, reciprocal_rank_fusion, Bm25Params, Bm25Variant, HybridMode, RrfParams,
    TextPostingIndex,
};
use pks_db::storage::tokenizer::{tokenize, AdaptiveTokenizer};
use pks_db::storage::vector::{distance, DistanceMetric, HnswConfig, HnswIndex, normalize};

use rstest::rstest;
use serde_json::json;

// ========================================================================
// HNSW insert/search 边界值与异常值
// ========================================================================

/// 空图插入第一个节点后，索引非空且可搜索到该节点
#[test]
fn hnsw_insert_first_node_creates_searchable_entry_point() {
    // Arrange — dim=2 的最小配置
    let config = HnswConfig {
        dim: 2,
        ..Default::default()
    };
    let mut index = HnswIndex::new(config);

    // Act — 插入第一个节点
    index.insert(1, vec![1.0, 0.0]);

    // Assert — 索引包含 1 个节点，搜索能命中
    assert_eq!(index.len(), 1, "插入后索引应包含 1 个节点");
    assert!(!index.is_empty(), "索引不应为空");
    let result = index.search(&[1.0, 0.0], 1);
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].0, 1, "搜索应命中刚插入的节点");
}

/// 插入维度不匹配的空向量（dim=0）时静默拒绝，索引保持为空
#[test]
fn hnsw_insert_rejects_dim_mismatch_zero_dim_vector() {
    // Arrange — config.dim=4，传入空向量（len=0）
    let config = HnswConfig {
        dim: 4,
        ..Default::default()
    };
    let mut index = HnswIndex::new(config);

    // Act — 插入维度不匹配的向量
    index.insert(1, vec![]);

    // Assert — insert 静默返回，索引仍为空
    assert_eq!(index.len(), 0, "维度不匹配的向量不应被插入");
    assert!(index.is_empty(), "索引应保持为空");
}

/// 插入 dim=1（最小有效维度）的向量成功并可搜索
#[test]
fn hnsw_insert_accepts_min_dim_one_vector() {
    // Arrange
    let config = HnswConfig {
        dim: 1,
        ..Default::default()
    };
    let mut index = HnswIndex::new(config);

    // Act
    index.insert(1, vec![0.5]);

    // Assert
    assert_eq!(index.len(), 1, "dim=1 向量应成功插入");
    let result = index.search(&[0.5], 1);
    assert_eq!(result.len(), 1);
}

/// 插入 dim=4096（高维度）的向量成功并可搜索
#[test]
fn hnsw_insert_accepts_high_dim_4096_vector() {
    // Arrange
    let config = HnswConfig {
        dim: 4096,
        ..Default::default()
    };
    let mut index = HnswIndex::new(config);
    let vector = vec![0.001_f32; 4096];

    // Act
    index.insert(1, vector);

    // Assert
    assert_eq!(index.len(), 1, "dim=4096 向量应成功插入");
    let result = index.search(&[0.001_f32; 4096], 1);
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].0, 1);
}

/// 搜索空图（0 个节点）返回空结果，不 panic
#[test]
fn hnsw_search_empty_graph_returns_empty() {
    // Arrange — 空索引
    let config = HnswConfig {
        dim: 2,
        ..Default::default()
    };
    let index = HnswIndex::new(config);

    // Act
    let result = index.search(&[1.0, 0.0], 10);

    // Assert
    assert!(result.is_empty(), "空图搜索应返回空结果");
}

/// 搜索 k=0 返回空结果
#[test]
fn hnsw_search_k_zero_returns_empty() {
    // Arrange — 插入 2 个节点
    let config = HnswConfig {
        dim: 2,
        ..Default::default()
    };
    let mut index = HnswIndex::new(config);
    index.insert(1, vec![1.0, 0.0]);
    index.insert(2, vec![0.0, 1.0]);

    // Act — k=0
    let result = index.search(&[1.0, 0.0], 0);

    // Assert
    assert!(result.is_empty(), "k=0 应返回空结果");
}

/// 搜索 k=1（最小有效值）返回单个最近邻
#[test]
fn hnsw_search_k_one_returns_single_result() {
    // Arrange
    let config = HnswConfig {
        dim: 2,
        ..Default::default()
    };
    let mut index = HnswIndex::new(config);
    index.insert(1, vec![1.0, 0.0]);
    index.insert(2, vec![0.0, 1.0]);

    // Act
    let result = index.search(&[1.0, 0.0], 1);

    // Assert
    assert_eq!(result.len(), 1, "k=1 应返回单个结果");
    assert_eq!(result[0].0, 1, "应返回最近的节点 id=1");
}

/// 搜索 k > 节点数时返回全部节点
#[test]
fn hnsw_search_k_exceeds_node_count_returns_all() {
    // Arrange — 插入 3 个节点
    let config = HnswConfig {
        dim: 2,
        ..Default::default()
    };
    let mut index = HnswIndex::new(config);
    index.insert(1, vec![1.0, 0.0]);
    index.insert(2, vec![0.0, 1.0]);
    index.insert(3, vec![0.5, 0.5]);

    // Act — k=100 远超节点数 3
    let result = index.search(&[1.0, 0.0], 100);

    // Assert — 返回全部 3 个节点
    assert_eq!(result.len(), 3, "k > 节点数时应返回全部节点");
}

/// 搜索 k=usize::MAX 不 panic 且返回全部节点
#[test]
fn hnsw_search_k_usize_max_returns_all() {
    // Arrange
    let config = HnswConfig {
        dim: 2,
        ..Default::default()
    };
    let mut index = HnswIndex::new(config);
    index.insert(1, vec![1.0, 0.0]);
    index.insert(2, vec![0.0, 1.0]);

    // Act — k=usize::MAX
    let result = index.search(&[1.0, 0.0], usize::MAX);

    // Assert — 不 panic，返回全部可用节点
    assert_eq!(result.len(), 2, "k=usize::MAX 应返回全部 2 个节点");
}

/// 使用 ef_search=0 调用 search_with_ef 仍能返回结果（ef 被 .max(k) 提升）
#[test]
fn hnsw_search_with_ef_zero_returns_results() {
    // Arrange
    let config = HnswConfig {
        dim: 2,
        ..Default::default()
    };
    let mut index = HnswIndex::new(config);
    index.insert(1, vec![1.0, 0.0]);
    index.insert(2, vec![0.0, 1.0]);

    // Act — ef_search=0，但 k=1，内部 ef=max(0,1)=1
    let result = index.search_with_ef(&[1.0, 0.0], 1, 0);

    // Assert — ef=0 被 max(k) 提升为 1，能返回 1 个结果
    assert_eq!(result.len(), 1, "ef_search=0 经 max(k) 提升后应返回结果");
}

/// 使用 ef_search=1（最小有效值）搜索正常
#[test]
fn hnsw_search_with_ef_one_returns_results() {
    // Arrange
    let config = HnswConfig {
        dim: 2,
        ..Default::default()
    };
    let mut index = HnswIndex::new(config);
    index.insert(1, vec![1.0, 0.0]);
    index.insert(2, vec![0.0, 1.0]);

    // Act
    let result = index.search_with_ef(&[1.0, 0.0], 1, 1);

    // Assert
    assert_eq!(result.len(), 1, "ef_search=1 应能返回结果");
    assert_eq!(result[0].0, 1);
}

/// 使用 ef_search=usize::MAX（极端值）搜索不 panic
#[test]
fn hnsw_search_with_ef_max_no_panic() {
    // Arrange
    let config = HnswConfig {
        dim: 2,
        ..Default::default()
    };
    let mut index = HnswIndex::new(config);
    index.insert(1, vec![1.0, 0.0]);
    index.insert(2, vec![0.0, 1.0]);

    // Act — ef_search=usize::MAX
    let result = index.search_with_ef(&[1.0, 0.0], 2, usize::MAX);

    // Assert — 不 panic，返回全部节点
    assert_eq!(result.len(), 2, "ef_search=usize::MAX 应返回全部节点");
}

/// 重复插入相同 id+vector 后，索引仍保持单条映射且可搜索
#[test]
fn hnsw_insert_duplicate_id_keeps_single_mapping() {
    // Arrange
    let config = HnswConfig {
        dim: 2,
        ..Default::default()
    };
    let mut index = HnswIndex::new(config);

    // Act — 重复插入相同 id 和向量
    index.insert(1, vec![1.0, 0.0]);
    index.insert(1, vec![1.0, 0.0]);

    // Assert — id_map 覆盖后仍为 1 条
    assert_eq!(index.len(), 1, "重复插入相同 id 后 len 应为 1");
    let result = index.search(&[1.0, 0.0], 1);
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].0, 1, "搜索应命中 id=1");
}

// ========================================================================
// distance 计算边界值与异常值
// ========================================================================

/// 空向量（dim=0）的距离计算返回度量特定的默认值
#[rstest]
#[case::cosine(DistanceMetric::Cosine, 1.0)] // 零范数 → 约定返回最大距离 1.0
#[case::l2(DistanceMetric::L2, 0.0)] // 空和=0, sqrt(0)=0
#[case::ip(DistanceMetric::InnerProduct, 0.0)] // 空点积=0, -0.0==0.0
fn distance_empty_vectors_returns_metric_default(
    #[case] metric: DistanceMetric,
    #[case] expected: f32,
) {
    // Arrange — 两个空向量
    let a: Vec<f32> = vec![];
    let b: Vec<f32> = vec![];

    // Act
    let result = distance(&a, &b, metric);

    // Assert
    assert!(
        (result - expected).abs() < 1e-6,
        "空向量 {:?} 距离应为 {}, 实际 {}",
        metric,
        expected,
        result
    );
}

/// 单元素向量的距离计算正确
#[rstest]
#[case::cosine(DistanceMetric::Cosine, 0.0)] // [1]vs[2]: 1-2/(1*2)=0
#[case::l2(DistanceMetric::L2, 1.0)] // |1-2|=1
#[case::ip(DistanceMetric::InnerProduct, -2.0)] // -(1*2)=-2
fn distance_single_element_vectors_correct(
    #[case] metric: DistanceMetric,
    #[case] expected: f32,
) {
    // Arrange
    let a = vec![1.0_f32];
    let b = vec![2.0_f32];

    // Act
    let result = distance(&a, &b, metric);

    // Assert
    assert!(
        (result - expected).abs() < 1e-5,
        "单元素 {:?} 距离应为 {}, 实际 {}",
        metric,
        expected,
        result
    );
}

/// 全零向量的距离计算：L2/IP 为 0，Cosine 为 1.0（零范数保护）
#[rstest]
#[case::cosine(DistanceMetric::Cosine, 1.0)]
#[case::l2(DistanceMetric::L2, 0.0)]
#[case::ip(DistanceMetric::InnerProduct, 0.0)]
fn distance_all_zero_vectors_returns_metric_default(
    #[case] metric: DistanceMetric,
    #[case] expected: f32,
) {
    // Arrange — 全零向量
    let a = vec![0.0_f32, 0.0, 0.0];
    let b = vec![0.0_f32, 0.0, 0.0];

    // Act
    let result = distance(&a, &b, metric);

    // Assert
    assert!(
        (result - expected).abs() < 1e-6,
        "零向量 {:?} 距离应为 {}, 实际 {}",
        metric,
        expected,
        result
    );
}

/// 相同非零向量的距离：L2/Cosine 为 0，IP 为负点积
#[rstest]
#[case::cosine(DistanceMetric::Cosine, 0.0)] // 1-cos=1-1=0
#[case::l2(DistanceMetric::L2, 0.0)]
#[case::ip(DistanceMetric::InnerProduct, -5.0)] // -(1*1+2*2)=-5
fn distance_identical_nonzero_vectors_returns_zero_or_neg_dot(
    #[case] metric: DistanceMetric,
    #[case] expected: f32,
) {
    // Arrange — 相同非零向量
    let v = vec![1.0_f32, 2.0];

    // Act
    let result = distance(&v, &v, metric);

    // Assert
    assert!(
        (result - expected).abs() < 1e-5,
        "相同向量 {:?} 距离应为 {}, 实际 {}",
        metric,
        expected,
        result
    );
}

/// 含 f32::INFINITY 的向量 L2 距离传播为无穷大
#[test]
fn distance_l2_infinity_vector_propagates_to_inf() {
    // Arrange — a 含 INFINITY, b 全零
    let a = vec![f32::INFINITY, 0.0];
    let b = vec![0.0, 0.0];

    // Act
    let result = distance(&a, &b, DistanceMetric::L2);

    // Assert — (inf-0)^2=inf, sqrt(inf)=inf
    assert!(
        result.is_infinite(),
        "含 INFINITY 的 L2 距离应为无穷大，实际 {}",
        result
    );
}

/// 含 NaN 的向量距离传播为 NaN（IEEE 754 语义）
#[test]
fn distance_nan_input_propagates_to_nan() {
    // Arrange — a 含 NaN
    let a = vec![f32::NAN, 1.0];
    let b = vec![1.0, 1.0];

    // Act
    let result = distance(&a, &b, DistanceMetric::L2);

    // Assert — NaN 参与运算后结果为 NaN
    assert!(
        result.is_nan(),
        "含 NaN 的距离结果应为 NaN，实际 {}",
        result
    );
}

/// 维度不匹配时（a 比 b 短）截断到较短向量计算（安全方向）
#[test]
fn distance_dim_mismatch_shorter_a_truncates_safely() {
    // Arrange — a=[1.0] 比 b=[1.0, 2.0, 3.0] 短
    // 注意：当前实现以 a.len() 为基准，a 短时读 b 不会越界
    let a = vec![1.0_f32];
    let b = vec![1.0_f32, 2.0, 3.0];

    // Act
    let result = distance(&a, &b, DistanceMetric::L2);

    // Assert — 仅比较第 0 个元素：(1.0-1.0)^2=0, sqrt=0
    assert!(
        (result - 0.0).abs() < 1e-6,
        "dim 不匹配截断后 L2 应为 0，实际 {}",
        result
    );
}

/// normalize 对零向量不修改（norm=0 时跳过除法）
#[test]
fn normalize_zero_vector_unchanged() {
    // Arrange
    let mut v = vec![0.0_f32, 0.0, 0.0];

    // Act
    normalize(&mut v);

    // Assert — 零范数时不做修改
    assert_eq!(v, vec![0.0, 0.0, 0.0], "零向量 normalize 后应保持不变");
}

/// normalize 对 3-4-5 向量正确归一化为单位向量
#[test]
fn normalize_standard_vector_correct() {
    // Arrange — [3,4] 的模为 5
    let mut v = vec![3.0_f32, 4.0];

    // Act
    normalize(&mut v);

    // Assert — 归一化后 [0.6, 0.8]
    assert!(
        (v[0] - 0.6).abs() < 1e-5,
        "normalize 后 x 分量应为 0.6，实际 {}",
        v[0]
    );
    assert!(
        (v[1] - 0.8).abs() < 1e-5,
        "normalize 后 y 分量应为 0.8，实际 {}",
        v[1]
    );
}

// ========================================================================
// tokenizer adaptive 边界值与异常值
// ========================================================================

/// 空字符串分词返回空列表
#[test]
fn tokenize_empty_string_returns_empty() {
    // Arrange

    // Act
    let tokens = tokenize("");

    // Assert
    assert!(tokens.is_empty(), "空字符串应返回空 token 列表");
}

/// 单个非停用词字符返回该字符
#[test]
fn tokenize_single_non_stopword_char_returns_token() {
    // Arrange — "x" 不在停用词表中

    // Act
    let tokens = tokenize("x");

    // Assert
    assert_eq!(tokens, vec!["x"], "单字符 'x' 应返回一个 token");
}

/// 纯空格字符串分词返回空列表
#[test]
fn tokenize_pure_whitespace_returns_empty() {
    // Arrange

    // Act
    let tokens = tokenize("    \t\n  ");

    // Assert
    assert!(tokens.is_empty(), "纯空格应返回空 token 列表");
}

/// 纯标点符号字符串分词返回空列表
#[test]
fn tokenize_pure_punctuation_returns_empty() {
    // Arrange

    // Act
    let tokens = tokenize(".,!?;:\"'()[]{}");

    // Assert
    assert!(tokens.is_empty(), "纯标点应返回空 token 列表");
}

/// 超长字符串（64KB）分词不 panic 且返回非空结果
#[test]
fn tokenize_long_string_64kb_no_panic() {
    // Arrange — 构造约 64KB 文本（"data " 重复 13108 次 ≈ 65540 字节）
    let long_text: String = std::iter::repeat("data ")
        .take(13108)
        .collect();

    // Act
    let tokens = tokenize(&long_text);

    // Assert — 不 panic 且返回非空（"data" 不是停用词）
    assert!(
        !tokens.is_empty(),
        "超长文本应返回非空 token 列表，实际 {} 个",
        tokens.len()
    );
    assert_eq!(
        tokens[0],
        "data",
        "第一个 token 应为 'data'"
    );
}

/// 中英混合文本分词正确分离中文段和英文段
#[test]
fn tokenize_mixed_chinese_english() {
    // Arrange — 中文在默认词典中有匹配词

    // Act
    let tokens = tokenize("数据库 hello world");

    // Assert — 应包含英文 token 且总结果非空
    assert!(
        tokens.iter().any(|t| t == "hello"),
        "中英混合应包含英文 token 'hello'，实际 {:?}",
        tokens
    );
    assert!(
        tokens.iter().any(|t| t == "world"),
        "中英混合应包含英文 token 'world'，实际 {:?}",
        tokens
    );
}

/// 全数字文本分词返回数字 token
#[test]
fn tokenize_all_digits_returns_numeric_tokens() {
    // Arrange

    // Act
    let tokens = tokenize("123 456 789");

    // Assert — 数字按空白拆分，保留为 token
    assert_eq!(
        tokens,
        vec!["123", "456", "789"],
        "全数字文本应按空白拆分为数字 token"
    );
}

/// 重复 token 不去重（tokenize 本身不做去重）
#[test]
fn tokenize_repeated_tokens_not_deduped() {
    // Arrange — "hello" 重复 3 次（非停用词）

    // Act
    let tokens = tokenize("hello hello hello");

    // Assert — tokenize 不去重，保留全部出现
    let hello_count = tokens.iter().filter(|t| *t == "hello").count();
    assert_eq!(
        hello_count, 3,
        "重复 token 不应被去重，实际出现 {} 次",
        hello_count
    );
}

// ========================================================================
// aho_corasick 间接测试（经由 AdaptiveTokenizer public API）
// ========================================================================

/// AdaptiveTokenizer 默认词典能匹配已知中文词
#[test]
fn adaptive_tokenizer_default_dict_matches_known_word() {
    // Arrange — "数据库" 在 CJK_DICTIONARY 中

    // Act
    let tokens = AdaptiveTokenizer::new().tokenize("数据库系统");

    // Assert — 应匹配出 "数据库"
    assert!(
        tokens.iter().any(|t| t == "数据库"),
        "默认词典应匹配 '数据库'，实际 {:?}",
        tokens
    );
}

/// AdaptiveTokenizer 自定义词典词能被匹配
#[test]
fn adaptive_tokenizer_custom_word_matched() {
    // Arrange — 添加自定义词典词
    let tokenizer = AdaptiveTokenizer::new();
    tokenizer.add_dictionary_word("自定义词典");

    // Act
    let tokens = tokenizer.tokenize("这是自定义词典测试");

    // Assert — 自定义词应出现在结果中
    assert!(
        tokens.iter().any(|t| t == "自定义词典"),
        "自定义词典词 '自定义词典' 应被匹配，实际 {:?}",
        tokens
    );
}

/// AdaptiveTokenizer 对不在词典中的中文走 bigram 回退
#[test]
fn adaptive_tokenizer_no_dict_match_falls_back_to_bigram() {
    // Arrange — 新建 tokenizer，输入不含词典词的中文
    let tokenizer = AdaptiveTokenizer::new();

    // Act — "唵嘛呢" 不在默认词典中
    let tokens = tokenizer.tokenize("唵嘛呢");

    // Assert — bigram 回退应产生非空结果
    assert!(
        !tokens.is_empty(),
        "无词典匹配时应走 bigram 回退，实际 {:?}",
        tokens
    );
}

// ========================================================================
// BM25 index/search 边界值与异常值
// ========================================================================

/// 插入空文档（无 token）后 doc_count 增加，但搜索任何词都不返回该文档
#[test]
fn bm25_insert_empty_doc_increments_count_but_not_searchable() {
    // Arrange
    let mut index = TextPostingIndex::new();

    // Act — 插入空文本
    index.insert_doc(1, "");

    // Assert — doc_count=1 但无 term 关联
    assert_eq!(
        index.doc_count(),
        1,
        "空文档插入后 doc_count 应为 1"
    );
    let result = index.search("anything", 10);
    assert!(
        result.is_empty(),
        "空文档不应出现在任何搜索结果中"
    );
}

/// 空查询搜索返回空结果
#[test]
fn bm25_search_empty_query_returns_empty() {
    // Arrange
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "hello world");

    // Act — 空查询
    let result = index.search("", 10);

    // Assert — tokenize("") 返回空 → 结果为空
    assert!(result.is_empty(), "空查询应返回空结果");
}

/// 单 token 查询返回包含该 token 的文档
#[test]
fn bm25_search_single_token_query_returns_doc() {
    // Arrange
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "rust programming language");
    index.insert_doc(2, "python scripting");

    // Act
    let result = index.search("rust", 10);

    // Assert — 仅文档 1 包含 "rust"
    assert_eq!(result.len(), 1, "应返回 1 个文档");
    assert_eq!(result[0].0, 1, "应返回 doc_id=1");
}

/// k1=0 时 BM25 分数等于 IDF（tf 饱和度最大，tf/tf=1）
#[test]
fn bm25_k1_zero_produces_idf_only_score() {
    // Arrange — k1=0 极端参数
    let params = Bm25Params {
        k1: 0.0,
        ..Default::default()
    };
    let mut index = TextPostingIndex::with_params(params);
    index.insert_doc(1, "rust programming");
    index.insert_doc(2, "python scripting");

    // Act
    let result = index.search("rust", 10);

    // Assert — 不 panic，score > 0（IDF>0），仅文档 1 命中
    assert_eq!(result.len(), 1);
    assert!(
        result[0].1 > 0.0,
        "k1=0 时 score 应为 IDF（正值），实际 {}",
        result[0].1
    );
}

/// b=0.0 时文档长度不影响评分（norm=1.0）
#[test]
fn bm25_b_zero_ignores_document_length() {
    // Arrange — b=0 完全忽略长度归一化
    let params = Bm25Params {
        b: 0.0,
        ..Default::default()
    };
    let mut index = TextPostingIndex::with_params(params);
    index.insert_doc(1, "rust deep learning vector database"); // 长文档
    index.insert_doc(2, "rust"); // 短文档

    // Act
    let result = index.search("rust", 10);

    // Assert — b=0 时 norm=1.0，两文档 tf=1 相同，score 应相等
    assert_eq!(result.len(), 2, "应返回两个文档");
    let score_diff = (result[0].1 - result[1].1).abs();
    assert!(
        score_diff < 1e-5,
        "b=0 时不同长度文档 score 应相同，差值 {}",
        score_diff
    );
}

/// b=1.0 时文档长度完全归一化（norm=doc_len/avgdl）
#[test]
fn bm25_b_one_full_length_normalization() {
    // Arrange — b=1.0 完全长度归一化
    let params = Bm25Params {
        b: 1.0,
        ..Default::default()
    };
    let mut index = TextPostingIndex::with_params(params);
    index.insert_doc(1, "rust deep learning"); // 长文档
    index.insert_doc(2, "rust"); // 短文档

    // Act
    let result = index.search("rust", 10);

    // Assert — 不 panic，返回两文档
    assert_eq!(result.len(), 2, "应返回两个文档");
    assert!(
        result.iter().all(|(_, s)| s.is_finite()),
        "b=1.0 时所有 score 应为有限值"
    );
}

/// IDF 边界：所有文档都包含查询词（df=total_docs），score 仍为正
#[test]
fn bm25_idf_boundary_all_docs_contain_term() {
    // Arrange — 3 个文档都包含 "rust"
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "rust");
    index.insert_doc(2, "rust");
    index.insert_doc(3, "rust");

    // Act — df=3=total_docs
    let result = index.search("rust", 10);

    // Assert — idf=((3-3+0.5)/(3+0.5)+1).ln()>0，所有文档 score > 0
    assert_eq!(result.len(), 3, "应返回全部 3 个文档");
    assert!(
        result.iter().all(|(_, s)| *s > 0.0 && s.is_finite()),
        "df=total_docs 时 score 仍应为正值"
    );
}

/// k1=f32::MAX 时搜索不 panic
#[test]
fn bm25_k1_max_no_panic() {
    // Arrange — k1=MAX 极端值
    let params = Bm25Params {
        k1: f32::MAX,
        ..Default::default()
    };
    let mut index = TextPostingIndex::with_params(params);
    index.insert_doc(1, "rust programming");

    // Act
    let result = index.search("rust", 10);

    // Assert — 不 panic，返回结果
    assert!(!result.is_empty(), "k1=f32::MAX 应仍能返回搜索结果");
    assert_eq!(result[0].0, 1);
}

/// 重复插入相同 doc_id 被忽略（幂等保护）
#[test]
fn bm25_insert_duplicate_doc_id_ignored() {
    // Arrange
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "hello world");

    // Act — 重复插入相同 doc_id
    index.insert_doc(1, "foo bar");

    // Assert — 第二次插入被忽略
    assert_eq!(index.doc_count(), 1, "重复 doc_id 不应增加计数");
    let result = index.search("foo", 10);
    assert!(
        result.is_empty(),
        "重复插入的内容不应被索引"
    );
    let result2 = index.search("hello", 10);
    assert_eq!(
        result2.len(),
        1,
        "原始内容应保留"
    );
}

// ========================================================================
// RRF 混合融合边界值与异常值
// ========================================================================

/// 空稀疏+空稠密列表融合返回空结果
#[test]
fn rrf_empty_lists_returns_empty() {
    // Arrange
    let sparse: Vec<(u64, f32)> = vec![];
    let dense: Vec<(u64, f32)> = vec![];
    let params = RrfParams::default();

    // Act
    let result = reciprocal_rank_fusion(&sparse, &dense, &params);

    // Assert
    assert!(result.is_empty(), "空列表融合应返回空结果");
}

/// 单结果列表融合返回单个融合结果
#[test]
fn rrf_single_result_each_list_returns_merged() {
    // Arrange
    let sparse = vec![(1u64, 0.9_f32)];
    let dense = vec![(2u64, 0.8_f32)];
    let params = RrfParams::default();

    // Act
    let result = reciprocal_rank_fusion(&sparse, &dense, &params);

    // Assert — 两个不同 id 合并，rank=0 各自贡献
    assert_eq!(result.len(), 2, "两个不同 id 应产生 2 个融合结果");
}

/// 所有结果相同 id 时，分数累加合并为单个高分结果
#[test]
fn rrf_all_same_ids_merges_scores() {
    // Arrange — 稀疏和稠密都有 id=1
    let sparse = vec![(1u64, 0.9_f32)];
    let dense = vec![(1u64, 0.8_f32)];
    let params = RrfParams::default();

    // Act
    let result = reciprocal_rank_fusion(&sparse, &dense, &params);

    // Assert — 同 id 分数累加，结果只有 1 条
    assert_eq!(result.len(), 1, "相同 id 应合并为单条");
    let expected = 1.0 / (60.0 + 1.0) + 1.0 / (60.0 + 1.0);
    assert!(
        (result[0].1 - expected).abs() < 1e-10,
        "同 id 分数应累加为 {}, 实际 {}",
        expected,
        result[0].1
    );
}

/// 不同 k 值的 RRF 融合产生不同的分数缩放
#[rstest]
#[case::k_zero(0u32)]
#[case::k_default(60u32)]
#[case::k_max(4294967295u32)]
fn rrf_various_k_values_produces_valid_scores(#[case] k: u32) {
    // Arrange — k=0 时分母为 rank+1（不除零）
    let sparse = vec![(1u64, 1.0_f32)];
    let dense: Vec<(u64, f32)> = vec![];
    let params = RrfParams {
        k,
        ..Default::default()
    };

    // Act
    let result = reciprocal_rank_fusion(&sparse, &dense, &params);

    // Assert — 不 panic，返回有效分数
    assert_eq!(result.len(), 1);
    let expected = 1.0 / (k as f64 + 0.0 + 1.0);
    assert!(
        (result[0].1 - expected).abs() < 1e-10,
        "k={} 时分数应为 {}, 实际 {}",
        k,
        expected,
        result[0].1
    );
}

/// auto_select_mode 在不同输入组合下返回正确模式
#[rstest]
#[case::both_high_sel(0.5_f32, true, true, HybridMode::Fusion)]
#[case::both_low_sel(0.1_f32, true, true, HybridMode::PostFilter)]
#[case::keyword_only(0.5_f32, true, false, HybridMode::PreFilter)]
#[case::vector_only(0.5_f32, false, true, HybridMode::PostFilter)]
#[case::neither(0.5_f32, false, false, HybridMode::Fusion)]
fn auto_select_mode_returns_expected(
    #[case] selectivity: f32,
    #[case] has_keywords: bool,
    #[case] has_vector: bool,
    #[case] expected: HybridMode,
) {
    // Act
    let mode = auto_select_mode(selectivity, has_keywords, has_vector);

    // Assert
    assert_eq!(
        mode, expected,
        "selectivity={}, keywords={}, vector={} 应返回 {:?}",
        selectivity, has_keywords, has_vector, expected
    );
}

// ========================================================================
// approximate_query sampling 边界值与异常值
// ========================================================================

/// 空总体（0 元素）采样返回空结果
#[test]
fn sampling_empty_population_returns_empty() {
    // Arrange
    let data: Vec<serde_json::Value> = vec![];

    // Act
    let result = uniform_sample(&data, 10);

    // Assert — data.len()=0 <= 10, 返回 data.to_vec() = 空
    assert!(result.is_empty(), "空总体采样应返回空列表");
}

/// sample_size=0 时返回全部数据（保护逻辑：0 或全量）
#[test]
fn sampling_sample_size_zero_returns_all_data() {
    // Arrange
    let data = vec![
        json!({"v": 1}),
        json!({"v": 2}),
        json!({"v": 3}),
    ];

    // Act — sample_size=0
    let result = uniform_sample(&data, 0);

    // Assert — sample_size=0 时返回全部数据（避免除零 panic）
    assert_eq!(
        result.len(),
        3,
        "sample_size=0 应返回全部 3 个元素"
    );
}

/// sample_size 等于总体大小时返回全部数据（全采样）
#[test]
fn sampling_sample_equals_population_returns_all() {
    // Arrange
    let data = vec![
        json!({"v": 1}),
        json!({"v": 2}),
        json!({"v": 3}),
    ];

    // Act — sample_size=3=total
    let result = uniform_sample(&data, 3);

    // Assert
    assert_eq!(
        result.len(),
        3,
        "sample_size=total 应返回全部 3 个元素"
    );
}

/// sample_size 超过总体大小时返回全部数据（不报错）
#[test]
fn sampling_sample_exceeds_population_returns_all() {
    // Arrange
    let data = vec![
        json!({"v": 1}),
        json!({"v": 2}),
    ];

    // Act — sample_size=1000 远超 total=2
    let result = uniform_sample(&data, 1000);

    // Assert — data.len() <= sample_size, 返回全部
    assert_eq!(
        result.len(),
        2,
        "sample_size > total 时应返回全部 2 个元素"
    );
}

/// approx_count 对空数据返回全零结果
#[test]
fn approx_count_empty_data_returns_zeros() {
    // Arrange
    let data: Vec<serde_json::Value> = vec![];
    let params = ApproxParams::default();

    // Act
    let result = approx_count(&data, &params);

    // Assert
    assert_eq!(result.estimate, 0.0, "空数据估计值应为 0");
    assert_eq!(result.sample_size, 0, "空数据采样数应为 0");
    assert_eq!(result.sampling_rate, 0.0, "空数据采样率应为 0");
}

/// approx_avg 对空数据返回全零结果
#[test]
fn approx_avg_empty_data_returns_zeros() {
    // Arrange
    let data: Vec<serde_json::Value> = vec![];
    let params = ApproxParams::default();

    // Act
    let result = approx_avg(&data, "value", &params);

    // Assert
    assert_eq!(result.estimate, 0.0, "空数据 AVG 估计值应为 0");
    assert_eq!(result.sample_size, 0);
}

/// calculate_sample_size 对 population=0 返回 0
#[test]
fn calculate_sample_size_zero_population_returns_zero() {
    // Arrange

    // Act — population=0
    let result = calculate_sample_size(0.95, 0.95, 0);

    // Assert — n_adjusted.max(30).min(0) = 0
    assert_eq!(
        result, 0,
        "population=0 时采样量应为 0"
    );
}

/// approx_count_distinct 对空数据返回全零结果
#[test]
fn approx_count_distinct_empty_data_returns_zeros() {
    // Arrange
    let data: Vec<serde_json::Value> = vec![];
    let params = ApproxParams::default();

    // Act
    let result = approx_count_distinct(&data, "field", &params);

    // Assert
    assert_eq!(result.estimate, 0.0, "空数据 distinct 估计值应为 0");
    assert_eq!(result.sample_size, 0);
}

/// approx_sum 对空数据返回全零结果
#[test]
fn approx_sum_empty_data_returns_zeros() {
    // Arrange
    let data: Vec<serde_json::Value> = vec![];
    let params = ApproxParams::default();

    // Act
    let result = approx_sum(&data, "value", &params);

    // Assert
    assert_eq!(result.estimate, 0.0, "空数据 SUM 估计值应为 0");
    assert_eq!(result.sample_size, 0);
}

/// max_sample_size >= total 时 approx_count 走精确路径（sampling_rate=1.0）
#[test]
fn approx_count_max_sample_ge_total_returns_exact() {
    // Arrange — 5 个元素，max_sample_size=1000
    let data: Vec<serde_json::Value> = (0..5).map(|i| json!({"id": i})).collect();
    let params = ApproxParams {
        max_sample_size: 1000,
        ..Default::default()
    };

    // Act
    let result = approx_count(&data, &params);

    // Assert — sample_size=min(1000,5)=5 >= total=5，走精确路径
    assert_eq!(result.estimate, 5.0, "全采样时估计值应等于精确值 5");
    assert_eq!(result.sampling_rate, 1.0, "全采样时采样率应为 1.0");
    assert_eq!(result.sample_size, 5, "全采样时 sample_size 应为 5");
}
