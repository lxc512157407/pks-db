//! 多引擎向量搜索路由器 — 搜索扩展方法（从 router_search.rs 拆分）
//!
//! 包含 DABS 自适应搜索、NaviX/MIPS/LEANN/SHG/CrackIVF 等论文算法的路由入口。

use super::super::hnsw::VectorId;
use super::adaptive::EngineType;
use super::router_core::VectorEngineRouter;

impl VectorEngineRouter {
    /// DABS 距离自适应搜索（NeurIPS 2025）
    pub fn search_adaptive(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        match self.active_engine {
            EngineType::Hnsw => self.hnsw.search_dabs(query, k),
            EngineType::IvfPq => {
                if let Some(ref ivf) = self.ivf_pq {
                    ivf.search_tribase(query, k)
                } else {
                    self.hnsw.search_dabs(query, k)
                }
            }
        }
    }

    /// DABS 过滤搜索
    pub fn search_adaptive_filtered<F>(
        &self,
        query: &[f32],
        k: usize,
        filter: F,
    ) -> Vec<(VectorId, f32)>
    where
        F: Fn(VectorId) -> bool,
    {
        match self.active_engine {
            // §22 解剖结论：默认走 search_filtered（选择性感知路由）——中低选择性经
            // post-filter 路径避免 DABS 全图遍历；原直连 search_dabs_filtered 会绕过
            // 路由、恒走慢路径（release 下 3.3ms vs post-filter 151µs）。
            EngineType::Hnsw => self.hnsw.search_filtered(query, k, filter),
            EngineType::IvfPq => {
                let candidates = self.search_adaptive(query, k * 5);
                let mut result: Vec<(VectorId, f32)> = candidates
                    .into_iter()
                    .filter(|(id, _)| filter(*id))
                    .collect();
                result.truncate(k);
                result
            }
        }
    }

    /// P18: NaviX 自适应过滤搜索（VLDB 2025）
    pub fn search_navi_x<F>(&self, query: &[f32], k: usize, filter: F) -> Vec<(VectorId, f32)>
    where
        F: Fn(VectorId) -> bool,
    {
        self.hnsw.search_navi_x(query, k, filter)
    }

    /// P19: Norm-Adaptive MIPS 搜索（SIGMOD 2026）
    pub fn search_mips(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        self.hnsw.search_mips(query, k)
    }

    /// LEANN 低存储搜索（MLSys 2026）
    ///
    /// 轻量级 ANN 搜索，存储开销极低，适合嵌入式场景
    pub fn search_leann(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        self.hnsw.search_leann(query, k)
    }

    /// SHG 层级快捷导航搜索（VLDB 2025）
    ///
    /// Shortcut-Hierarchy Graph，通过预建快捷路径加速图导航
    pub fn search_shg(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        self.hnsw.search_shg(query, k)
    }

    /// CrackIVF 冷启动裂变搜索（VLDB 2025）
    ///
    /// 查询驱动的自适应分区搜索，零索引初始化时间。
    /// 每次搜索后自动"裂开"空间，逐步优化分区。
    pub fn search_crack_ivf(&mut self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        if let Some(ref mut ci) = self.crack_ivf {
            ci.search(query, k)
        } else {
            self.search(query, k)
        }
    }
}
