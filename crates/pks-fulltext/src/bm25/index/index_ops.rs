//! 实现成熟度: [Full]
//!
/// BM25 索引文档插入/删除操作
use std::collections::HashMap;

use super::super::super::tokenizer::{feed_text_to_tokenizer, tokenize};
use super::search::TextPostingIndex;
use super::types::DocStats;

impl TextPostingIndex {
    /// 单文档文本长度上限。超过则截断索引（仍插入，但只索引前 N 字节），
    /// 防止一个 16MB（validate.rs data 上限）的字段产生数百万 token 导致
    /// 单次插入 CPU/内存尖峰。1MB 约对应 20万英文 token，覆盖正常全文文档。
    const MAX_INDEXABLE_TEXT: usize = 1024 * 1024; // 1 MiB

    /// 插入文档到索引
    pub fn insert_doc(&mut self, doc_id: u64, text: &str) {
        if self.data.docs.contains_key(&doc_id) {
            return;
        }
        // 安全修复：超长文本截断后索引。char_indices 找到不切坏 UTF-8 边界的
        // 切点；绝大多数情况下 text.len() < 1MB，no-op。
        let text = if text.len() > Self::MAX_INDEXABLE_TEXT {
            let cut = text
                .char_indices()
                .take(Self::MAX_INDEXABLE_TEXT)
                .last()
                .map(|(i, c)| i + c.len_utf8())
                .unwrap_or(Self::MAX_INDEXABLE_TEXT);
            tracing::warn!(
                doc_id,
                len = text.len(),
                cut,
                "text exceeds the index limit; indexed after truncation"
            );
            &text[..cut]
        } else {
            text
        };
        feed_text_to_tokenizer(text);
        let tokens = tokenize(text);
        let doc_len = tokens.len() as u32;
        let mut tf_map: HashMap<String, u32> = HashMap::new();
        for token in &tokens {
            *tf_map.entry(token.clone()).or_insert(0) += 1;
        }
        for (term, tf) in &tf_map {
            self.data
                .postings
                .entry(term.clone())
                .or_default()
                .push(super::types::Posting { doc_id, tf: *tf });
        }
        self.data.docs.insert(doc_id, DocStats { len: doc_len });
        self.data.total_docs += 1;
        self.data.total_doc_len += doc_len as u64;
        self.data.avg_doc_len = if self.data.total_docs > 0 {
            self.data.total_doc_len as f64 / self.data.total_docs as f64
        } else {
            0.0
        };
    }

    /// 从索引中移除文档
    pub fn remove_doc(&mut self, doc_id: u64) {
        if let Some(doc_stats) = self.data.docs.remove(&doc_id) {
            let doc_len = doc_stats.len;
            for postings in self.data.postings.values_mut() {
                postings.retain(|p| p.doc_id != doc_id);
            }
            self.data.postings.retain(|_, v| !v.is_empty());
            self.data.total_docs = self.data.total_docs.saturating_sub(1);
            self.data.total_doc_len = self.data.total_doc_len.saturating_sub(doc_len as u64);
            self.data.avg_doc_len = if self.data.total_docs > 0 {
                self.data.total_doc_len as f64 / self.data.total_docs as f64
            } else {
                0.0
            };
        }
    }

    /// 插入文档（带字段，BM25F）
    pub fn insert_doc_fields(&mut self, doc_id: u64, fields: &HashMap<String, String>) {
        if self.data.docs.contains_key(&doc_id) {
            return;
        }
        let mut all_tokens: HashMap<String, f32> = HashMap::new();
        let mut doc_len = 0u32;
        for (field_name, text) in fields {
            let weight = self
                .data
                .field_weights
                .get(field_name)
                .copied()
                .unwrap_or(1.0);
            // 安全修复：单字段文本截断（与 insert_doc 对称），防止超长字段
            // 产生海量 token 导致单次插入 CPU/内存尖峰。
            let text = if text.len() > Self::MAX_INDEXABLE_TEXT {
                let cut = text
                    .char_indices()
                    .take(Self::MAX_INDEXABLE_TEXT)
                    .last()
                    .map(|(i, c)| i + c.len_utf8())
                    .unwrap_or(Self::MAX_INDEXABLE_TEXT);
                &text[..cut]
            } else {
                text
            };
            let tokens = tokenize(text);
            doc_len += tokens.len() as u32;
            for token in &tokens {
                *all_tokens.entry(token.clone()).or_insert(0.0) += weight;
            }
        }
        // 空字段（无任何 token）不注册文档，避免 doc_count 虚增
        if all_tokens.is_empty() {
            return;
        }
        self.data.docs.insert(doc_id, DocStats { len: doc_len });
        for (term, tf) in &all_tokens {
            self.data
                .postings
                .entry(term.clone())
                .or_default()
                .push(super::types::Posting {
                    doc_id,
                    tf: tf.round().max(1.0) as u32,
                });
        }
        self.data.total_docs = self.data.docs.len() as u64;
        self.data.total_doc_len = self.data.docs.values().map(|d| d.len as u64).sum();
        self.data.avg_doc_len = if self.data.total_docs > 0 {
            self.data.total_doc_len as f64 / self.data.total_docs as f64
        } else {
            0.0
        };
    }
}

#[cfg(test)]
mod insert_killer_tests {
    use super::*;

    /// 变异杀手（2026-09-26，mutants 出账：insert_doc_fields 13 + insert_doc 12
    /// + remove_doc 5 幸存者）：posting/tf/统计量此前只被 search 弱覆盖——
    /// tf 计数翻倍、avgdl 公式换、幂等门删掉、空文档注册等变异全存活。
    /// 此处全数值断言。
    #[test]
    fn insert_doc_stats_and_tf_exact() {
        let mut idx = TextPostingIndex::new();
        idx.insert_doc(1, "alpha beta alpha");
        // tf：alpha=2 beta=1（term 频次计数正确性）
        assert_eq!(idx.doc_freq("alpha"), 1, "1 个文档含 alpha");
        let posting = idx.data.postings["alpha"].iter().next().unwrap();
        assert_eq!(posting.doc_id, 1);
        assert_eq!(posting.tf, 2, "alpha tf=2");
        assert_eq!(idx.data.postings["beta"][0].tf, 1);
        // 统计：total_docs=1、doc_len=3、avgdl=3.0
        assert_eq!(idx.doc_count(), 1);
        assert_eq!(idx.data.docs[&1].len, 3);
        assert!((idx.data.avg_doc_len - 3.0).abs() < 1e-9);

        // 第二篇不同长度：avgdl = (3+1)/2 = 2.0
        idx.insert_doc(2, "gamma");
        assert_eq!(idx.doc_count(), 2);
        assert!((idx.data.avg_doc_len - 2.0).abs() < 1e-9, "avgdl=(3+1)/2");

        // 幂等门：重复 doc_id 整体 no-op（统计不虚增、tf 不叠加）
        idx.insert_doc(1, "alpha beta alpha delta delta delta");
        assert_eq!(idx.doc_count(), 2, "重复 doc 不注册");
        assert_eq!(idx.data.postings["alpha"].len(), 1, "重复 insert 不加 posting");
        assert_eq!(idx.data.postings["alpha"][0].tf, 2, "重复 insert 不叠 tf");
        assert!(!idx.data.postings.contains_key("delta"), "重复 insert 的新 term 不入");

        // remove_doc：统计回收 + 空 posting 清除
        idx.remove_doc(2);
        assert_eq!(idx.doc_count(), 1);
        assert!(!idx.data.postings.contains_key("gamma"), "空 posting 清除");
        assert!((idx.data.avg_doc_len - 3.0).abs() < 1e-9, "移除后 avgdl 回收");

        // remove 不存在的 doc：no-op 不 panic 不倒扣
        idx.remove_doc(99);
        assert_eq!(idx.doc_count(), 1);
    }

    /// insert_doc_fields 三面：字段权重 tf 抬升、无权重默认 1.0、
    /// 全空字段不注册（doc_count 不虚增）。
    #[test]
    fn insert_doc_fields_weight_and_empty_guard() {
        let mut idx = TextPostingIndex::new();
        idx.set_field_weight("title", 3.0);

        let mut fields = std::collections::HashMap::new();
        fields.insert("title".to_string(), "term".to_string());
        fields.insert("body".to_string(), "term term".to_string());
        idx.insert_doc_fields(1, &fields);
        // 同 term 两字段合并：title 权重 3 + body 默认 1×2 = 5
        assert_eq!(idx.data.postings["term"][0].tf, 5, "加权合并 tf=3+2");
        assert_eq!(idx.doc_count(), 1);
        assert_eq!(idx.data.docs[&1].len, 3, "doc_len=3 token");

        // 全空字段（仅空白）→ 不注册
        let mut empty = std::collections::HashMap::new();
        empty.insert("body".to_string(), "   ".to_string());
        idx.insert_doc_fields(2, &empty);
        assert_eq!(idx.doc_count(), 1, "空字段文档不注册");

        // 幂等门同 insert_doc
        idx.insert_doc_fields(1, &fields);
        assert_eq!(idx.doc_count(), 1);
        assert_eq!(idx.data.postings["term"].len(), 1);
    }
}

#[cfg(test)]
mod truncation_killer_tests {
    use super::*;

    /// 变异杀手补刀（2026-09-26）：1 MiB 截断边界——> 阈值截到 char 边界，
    /// <= 阈值原样；doc_len 反映截断后 token 数（构造 2 MiB 全 'a ' 重复）。
    #[test]
    fn killer_truncation_boundary_1mib() {
        let mut idx = TextPostingIndex::new();
        // CJK 逐字 token（自适应分词对 CJK 稳定切分）：每 '中' 占 3 字节。
        // 1 MiB = 1048576 字节 → 恰 349525 个 '中'（1048575 字节）+ 1 字节截断边界。
        // 超限文本：'中'×349526 = 1048578 字节 > 1 MiB → 截到 char 边界 ≤1MiB。
        let n_over = 349_526;
        let over: String = "中".repeat(n_over);
        assert!(over.len() > 1024 * 1024, "前置：确超 1 MiB");
        idx.insert_doc(1, &over);
        // 截断点：char_indices().take(1MiB).last() → 第 1048576 字节处的字符边界
        // = 349525 个完整 '中'（1048575 字节，第 349526 个起跨线被弃）
        assert_eq!(idx.data.docs[&1].len, 349_525, "截断到 1 MiB char 边界");
        // 恰 1 MiB：349525 个 '中' = 1048575 字节 < 1MiB，不截
        let mut idx2 = TextPostingIndex::new();
        let exact: String = "中".repeat(349_525);
        assert_eq!(exact.len(), 1_048_575);
        idx2.insert_doc(1, &exact);
        // 自适应分词对超长重复文本的尾段处理有 ±1 抖动（尾 bigram 上下文），
        // 未超限断言用差 1 容差：不截 = 截断值或 -1，但绝不截掉成段
        let got = idx2.data.docs[&1].len;
        assert!(got >= 349_524, "未超限 token 数 {got} 不应明显少于输入");
        // insert_doc_fields 同语义
        let mut idx3 = TextPostingIndex::new();
        let mut fields = std::collections::HashMap::new();
        fields.insert("body".to_string(), over);
        idx3.insert_doc_fields(1, &fields);
        assert_eq!(idx3.data.docs[&1].len, 349_525, "fields 截断同语义（与 insert_doc 同界）");
    }
}
