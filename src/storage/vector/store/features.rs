//! 可选功能模块接入
//!
//! 提供 Watermark / GraphVector / IVF² / SVFusion 的 store 层封装。
//! 这些模块通过 enable_* 方法激活后可用。

use super::core::VectorStore;
use super::SearchResult;

impl VectorStore {
    // ===== Watermark =====

    /// 嵌入向量水印（版权保护）
    ///
    /// 将数据水印嵌入到 HNSW 索引的向量中，用于版权追溯。
    pub fn embed_watermark(&mut self, data: &[u8]) -> Result<usize, String> {
        if let Some(ref mut wm) = self.watermark {
            wm.embed(&mut self.router.hnsw, data)
        } else {
            Err("水印功能未启用，请先调用 enable_watermark()".into())
        }
    }

    /// 验证向量水印
    ///
    /// 检查索引中的水印是否与预期数据匹配。
    pub fn verify_watermark(&self, expected: &[u8]) -> super::super::watermark::WatermarkVerifyResult {
        if let Some(ref wm) = self.watermark {
            wm.verify(&self.router.hnsw, expected)
        } else {
            super::super::watermark::WatermarkVerifyResult {
                detected: false,
                matched_bits: 0,
                total_bits: 0,
                confidence: 0.0,
                extracted_data: vec![],
            }
        }
    }

    // ===== GraphVector =====

    /// 图+向量混合搜索（TigerVector VLDB 2025）
    ///
    /// 结合图结构（节点标签/边关系）和向量相似度进行联合检索。
    /// A32: 需要 &mut self 以支持 LSH ANN 索引初始化
    pub fn graph_vector_search(&mut self, query: &[f32], k: usize) -> Vec<SearchResult> {
        if let Some(ref mut gv) = self.graph_vector {
            gv.vector_search(query, k)
                .into_iter()
                .map(|(id, score)| SearchResult { id, score })
                .collect()
        } else {
            self.router
                .search(query, k)
                .into_iter()
                .map(|(id, score)| SearchResult { id, score })
                .collect()
        }
    }

    // ===== IVF² =====

    /// IVF² 属性融合搜索（ICML 2025）
    ///
    /// 倒排文件索引 + 属性倒排索引联合搜索，
    /// 支持结构化属性过滤（标签、数值范围等）。
    pub fn ivf2_search(&self, query: &[f32], k: usize) -> Vec<SearchResult> {
        if let Some(ref ivf2) = self.ivf2 {
            ivf2.search(query, k, &[])
                .into_iter()
                .map(|(id, score)| SearchResult { id, score })
                .collect()
        } else {
            self.router
                .search(query, k)
                .into_iter()
                .map(|(id, score)| SearchResult { id, score })
                .collect()
        }
    }

    // ===== SVFusion =====

    /// SVFusion CPU-GPU 协同搜索（VLDB 2025）
    ///
    /// 在 CPU 和 GPU 间智能分配搜索任务，最大化吞吐。
    pub fn svfusion_search(&mut self, query: &[f32], k: usize) -> Vec<SearchResult> {
        if let Some(ref mut svf) = self.svfusion {
            let max_candidates = k * 10;
            svf.search(query, k, max_candidates)
                .into_iter()
                .map(|(id, score)| SearchResult { id, score })
                .collect()
        } else {
            self.router
                .search(query, k)
                .into_iter()
                .map(|(id, score)| SearchResult { id, score })
                .collect()
        }
    }
}
