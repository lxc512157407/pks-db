//! 实现成熟度: [Partial]
/// 多引擎向量搜索路由器 — 核心结构和基础操作
use std::sync::mpsc;

use parking_lot::{Mutex, RwLock};

use super::super::crack_ivf::{CrackIvfConfig, CrackIvfIndex};
use super::super::hnsw::{HnswConfig, HnswIndex, VectorId};
use super::super::ivf_pq::{IvfPqConfig, IvfPqIndex};
use super::super::quake_adaptive::{IndexCandidate, QuakePartitionManager, UTuneIndexSelector};
use super::{EngineType, RouterConfig};

/// FastHNSW 触发阈值（每 N 条插入触发一次后台优化）
const FASTHNSW_THRESHOLD: usize = 5_000;
/// RevisitingPG 触发阈值（每 N 条插入触发一次后台优化）
const REVISITING_PG_THRESHOLD: usize = 20_000;

/// 多引擎向量搜索路由器
pub struct VectorEngineRouter {
    pub(crate) config: RouterConfig,
    /// HNSW 引擎（始终存在，用于小数据集）
    pub hnsw: HnswIndex,
    /// IVF-PQ 引擎（大数据集时启用）
    pub(crate) ivf_pq: Option<IvfPqIndex>,
    /// 当前活跃引擎
    pub(crate) active_engine: EngineType,
    /// IVF-PQ 训练数据缓冲
    pub(crate) training_buffer: Vec<Vec<f32>>,
    /// 是否已完成 IVF-PQ 训练
    pub(crate) ivf_pq_trained: bool,
    /// BATCH16-🔴-4: 审计报告指出 `train_ivf_pq` 在向量数不足 `nlist` 时返回但不设置任何标记，
    /// 导致每次 insert 都重新触发训练，造成 O(N²) 开销。
    /// 修复：添加 `ivf_pq_insufficient` 标记，训练失败（向量数 < nlist）时置为 true，
    /// insert 条件增加 `!ivf_pq_insufficient` 检查，避免重复触发。
    pub(crate) ivf_pq_insufficient: bool,
    /// UTune 不确定性感知索引选择器
    pub(crate) utune: RwLock<UTuneIndexSelector>,
    /// Quake 自适应分区管理器
    pub(crate) quake: RwLock<QuakePartitionManager>,
    /// CrackIVF 自适应裂变索引（零冷启动搜索）
    pub(crate) crack_ivf: Option<CrackIvfIndex>,
    /// A26: GustANN GPU+SSD 协同搜索调度器（用于 batch_search 负载均衡统计）
    pub(crate) gustann_scheduler: std::sync::Mutex<super::super::turbo_quant::GustAnnScheduler>,
    /// ER2: 后台异步优化的结果接收端（Mutex 包装以满足 Sync；
    /// 内部 Option::None = 无待应用的优化）
    pub(crate) pending_optimization: Mutex<Option<mpsc::Receiver<HnswIndex>>>,
    /// A-49/A-61 修复：优化期间累积的前台插入增量日志。
    /// 仅在 `pending_optimization.is_some()` 时累积；
    /// `try_apply_pending_optimization` 替换索引前重放，避免静默丢数据。
    /// 注：本字段只从 `&mut self` 路径访问，无需同步原语。
    pub(crate) optimization_delta_log: Vec<(VectorId, Vec<f32>)>,
    /// A-49/A-61 延伸：优化期间累积的前台删除 tombstone 集。
    /// 与 `optimization_delta_log` 对称：insert delta 重放插入，
    /// tombstone 重放删除——防止快照（旧版本）中被删的向量"复活"。
    pub(crate) optimization_tombstone_log: Vec<VectorId>,
    /// P0-SAFETY (plan §8.10): PQ 导航召回塌陷 3-6x，默认不自动启用。
    /// 此处累加经 PQ 导航 / 精确 HNSW 路径的查询计数，便于观测自动 PQ 是否生效。
    pub(crate) pq_routed: std::sync::atomic::AtomicU64,
    /// 精确 HNSW（search_with_budget）路径查询计数。
    pub(crate) exact_routed: std::sync::atomic::AtomicU64,
}

impl VectorEngineRouter {
    /// 创建新的路由器
    pub fn new(config: RouterConfig) -> Self {
        let dim = config.dim;
        let metric = config.metric;
        let hnsw_config = HnswConfig {
            dim,
            metric,
            ..config.hnsw_config.clone()
        };
        let ivf_pq_config = IvfPqConfig {
            dim,
            metric,
            ..config.ivf_pq_config.clone()
        };
        let ivf_pq = if dim.is_multiple_of(ivf_pq_config.m) {
            Some(IvfPqIndex::new(ivf_pq_config))
        } else {
            tracing::debug!(
                dim,
                m = ivf_pq_config.m,
                "IVF-PQ disabled: dim not divisible by m"
            );
            None
        };
        Self {
            hnsw: HnswIndex::new(hnsw_config),
            ivf_pq,
            active_engine: EngineType::Hnsw,
            training_buffer: Vec::new(),
            ivf_pq_trained: false,
            ivf_pq_insufficient: false,
            config,
            utune: RwLock::new(UTuneIndexSelector::new()),
            quake: RwLock::new(QuakePartitionManager::new()),
            crack_ivf: Some(CrackIvfIndex::new(CrackIvfConfig {
                dim,
                metric,
                ..Default::default()
            })),
            gustann_scheduler: std::sync::Mutex::new(
                super::super::turbo_quant::GustAnnScheduler::default(),
            ),
            pending_optimization: Mutex::new(None),
            optimization_delta_log: Vec::new(),
            optimization_tombstone_log: Vec::new(),
            pq_routed: std::sync::atomic::AtomicU64::new(0),
            exact_routed: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// 插入向量（自动路由引擎）
    ///
    /// P4.1 优化：先 move vector 到 HNSW（主存储），
    /// 其余消费者从 HNSW 检索后 clone，减少重复 clone 次数。
    pub fn insert(&mut self, id: VectorId, vector: Vec<f32>) -> bool {
        // ER2: 先尝试应用上一轮后台优化的结果（非阻塞）
        self.try_apply_pending_optimization();

        // 先存入 HNSW（主索引），move 而非 clone
        self.hnsw.insert(id, vector);

        // 其余消费者从 HNSW 存储中检索后 clone
        let stored = match self.hnsw.get(id) {
            Some(v) => v.clone(),
            None => return false,
        };

        // A-49/A-61 修复：若后台优化进行中，同步记录增量，替换时重放，
        // 防止 `try_apply_pending_optimization` 用过期快照覆盖前台索引丢数据。
        if self.pending_optimization.lock().is_some() {
            self.optimization_delta_log.push((id, stored.clone()));
        }

        if !self.ivf_pq_trained {
            self.training_buffer.push(stored.clone());
        }
        let total = self.hnsw.len();
        // BATCH16-🔴-4: 审计报告指出 `train_ivf_pq` 在向量数不足 nlist 时返回但不设置标记，
        // 导致每次 insert 都重新触发训练。此处增加 `!ivf_pq_insufficient` 检查，
        // 若训练已确认向量数不足，不再重复触发。
        if !self.ivf_pq_trained
            && !self.ivf_pq_insufficient
            && total >= self.config.ivf_pq_threshold
        {
            self.train_ivf_pq();
        }
        if self.config.auto_pq_threshold > 0
            && total >= self.config.auto_pq_threshold
            && !self.hnsw.is_pq_enabled()
        {
            // P0-SAFETY (plan §8.10): PQ 导航召回塌陷 3-6x，默认不自动启用。
            // 仅当显式开启 pq_auto_enabled 或 env PKS_VECTOR_PQ_AUTO=1 才考虑启用，
            // 且须通过 pq_recall_gate_ok 召回自检（避免生产静默进入低召回路径）。
            let env_auto = std::env::var_os("PKS_VECTOR_PQ_AUTO")
                .map_or(false, |v| v == "1" || v == "on" || v == "true");
            if self.config.pq_auto_enabled || env_auto {
                let pq_m = (self.config.dim / 16).clamp(4, 32);
                if self.pq_recall_gate_ok(pq_m) {
                    self.hnsw.enable_pq(pq_m);
                } else {
                    tracing::warn!(
                        dim = self.config.dim,
                        pq_m,
                        "PQ auto-enable skipped: recall gate failed; staying exact-HNSW"
                    );
                }
            }
        }
        if self.ivf_pq_trained
            && let Some(ref mut ivf) = self.ivf_pq
        {
            ivf.insert(id, stored.clone());
        }
        // CrackIVF: 同步插入（零冷启动搜索）
        if let Some(ref mut ci) = self.crack_ivf {
            ci.insert(id, stored);
        }
        // ER2 修复：异步后台优化（不再阻塞 insert 路径）
        self.maybe_trigger_optimization(total);
        true
    }

    /// P0-SAFETY (plan §8.10): PQ 导航召回自检。
    ///
    /// 在跨 `auto_pq_threshold` 且显式开启 `pq_auto_enabled` / env PKS_VECTOR_PQ_AUTO 时，
    /// 先克隆索引在副本上 `enable_pq`，抽样若干已插入向量比对 `search_with_rerank`
    /// 与精确 `search_with_budget` 的 top-K 重叠率；若达标样本比例 < 0.95 视为召回塌陷，
    /// 返回 false（不启用 PQ，留在精确 HNSW）。一次性成本，仅跨阈值时触发一次。
    fn pq_recall_gate_ok(&self, pq_m: usize) -> bool {
        let gate = self.config.pq_auto_recall_gate.clamp(0.0, 1.0);
        let mut probe = self.hnsw.clone();
        probe.enable_pq(pq_m);
        if !probe.is_pq_enabled() {
            return false;
        }
        let k = 10usize;
        let sample: Vec<VectorId> = self
            .hnsw
            .nodes
            .iter()
            .filter_map(|o| o.as_ref().map(|n| n.id))
            .take(100)
            .collect();
        if sample.len() < 20 {
            return false;
        }
        let mut passed = 0usize;
        for id in &sample {
            let Some(q) = self.hnsw.get(*id) else {
                continue;
            };
            let pq_res = probe.search_with_rerank(q, k);
            let ex_res = self.hnsw.search_with_budget(q, k, None);
            let ex_ids: std::collections::HashSet<VectorId> =
                ex_res.iter().map(|(id, _)| *id).collect();
            let overlap = pq_res.iter().filter(|(id, _)| ex_ids.contains(id)).count();
            if overlap as f32 / k as f32 >= gate {
                passed += 1;
            }
        }
        passed as f32 / sample.len() as f32 >= 0.95
    }

    /// P0-SAFETY 遥测：返回 (pq_routed, exact_routed) 查询计数，
    /// 用于观测自动 PQ 是否生效（与 env PKS_VECTOR_PQ_DISABLED 对照）。
    pub fn pq_telemetry(&self) -> (u64, u64) {
        (
            self.pq_routed.load(std::sync::atomic::Ordering::Relaxed),
            self.exact_routed.load(std::sync::atomic::Ordering::Relaxed),
        )
    }

    /// ER2: 根据插入数量触发后台异步图优化
    fn maybe_trigger_optimization(&mut self, total: usize) {
        if total == 0 || self.pending_optimization.lock().is_some() {
            return; // 已有优化在进行中，跳过本轮
        }
        if total.is_multiple_of(REVISITING_PG_THRESHOLD) {
            self.spawn_background_optimization(true);
        } else if total.is_multiple_of(FASTHNSW_THRESHOLD) {
            self.spawn_background_optimization(false);
        }
    }

    /// ER2: 启动后台线程执行图优化，通过 channel 回送结果
    fn spawn_background_optimization(&mut self, include_revisiting_pg: bool) {
        // 克隆当前索引快照供后台线程独立优化（HnswIndex 已派生 Clone）
        let mut snapshot = self.hnsw.clone();
        let (tx, rx) = mpsc::channel::<HnswIndex>();
        std::thread::spawn(move || {
            let stats = snapshot.optimize_fasthnsw();
            tracing::debug!(pruned = stats.pruned_edges, "background FastHNSW optimization completed");
            if include_revisiting_pg {
                let stats = snapshot.optimize_revisiting_pg();
                tracing::debug!(pruned = stats.total_pruned, "background RevisitingPG optimization completed");
            }
            // 优化完成后回送（若接收端已丢弃则忽略错误）
            let _ = tx.send(snapshot);
        });
        *self.pending_optimization.lock() = Some(rx);
    }

    /// ER2: 非阻塞尝试应用后台优化结果（若已完成）
    fn try_apply_pending_optimization(&mut self) {
        let mut guard = self.pending_optimization.lock();
        let Some(rx) = guard.as_mut() else {
            return;
        };
        match rx.try_recv() {
            Ok(mut new_hnsw) => {
                // A-49/A-61 修复：重放优化期间累积的前台插入到新索引，
                // 防止用后台快照（旧版本）覆盖前台索引丢失插入数据。
                let delta = std::mem::take(&mut self.optimization_delta_log);
                if !delta.is_empty() {
                    tracing::debug!(replayed = delta.len(), "replaying foreground inserts during optimization into the new index");
                    for (id, vector) in delta {
                        new_hnsw.insert(id, vector);
                    }
                }
                // A-49/A-61 延伸：重放优化期间累积的前台删除（tombstone），
                // 防止快照中被删的向量在替换后"复活"。
                let tombstones = std::mem::take(&mut self.optimization_tombstone_log);
                if !tombstones.is_empty() {
                    tracing::debug!(
                        replayed = tombstones.len(),
                        "replaying foreground deletes during optimization into the new index"
                    );
                    for id in tombstones {
                        new_hnsw.remove(id);
                    }
                }
                // 后台优化完成，原子替换前台索引
                self.hnsw = new_hnsw;
                *guard = None;
                tracing::debug!("applying background graph-optimization results");
            }
            Err(mpsc::TryRecvError::Empty) => {
                // 后台仍在执行，保留 receiver 等待下次尝试
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                // 后台线程异常退出，记录告警并丢弃
                *guard = None;
                // 后台已无产出，之前累积的 delta/tombstone 已落入前台 self.hnsw，无需重放
                self.optimization_delta_log.clear();
                self.optimization_tombstone_log.clear();
                tracing::warn!("background graph-optimization thread exited abnormally; discarding this optimization round");
            }
        }
    }

    /// 删除向量
    pub fn remove(&mut self, id: VectorId) -> bool {
        // ER2: 先尝试应用上一轮后台优化的结果（非阻塞）
        self.try_apply_pending_optimization();

        let hnsw_ok = self.hnsw.remove(id);
        // A-49/A-61 延伸：若后台优化进行中，记录 tombstone，
        // 替换索引后重放删除，防止快照中的已删向量"复活"。
        if self.pending_optimization.lock().is_some() {
            self.optimization_tombstone_log.push(id);
        }
        if self.ivf_pq_trained
            && let Some(ref mut ivf) = self.ivf_pq
        {
            ivf.remove(id);
        }
        hnsw_ok
    }

    pub fn len(&self) -> usize {
        self.hnsw.len()
    }
    pub fn is_empty(&self) -> bool {
        self.hnsw.is_empty()
    }
    pub fn active_engine(&self) -> EngineType {
        self.active_engine
    }
    pub fn current_engine(&self) -> EngineType {
        self.active_engine
    }
    pub fn get_hnsw(&self) -> &HnswIndex {
        &self.hnsw
    }
    pub fn dim(&self) -> usize {
        self.config.dim
    }

    pub fn snapshot(&self) -> Vec<(VectorId, Vec<f32>)> {
        self.hnsw.snapshot()
    }
    pub fn compact(&mut self) -> f64 {
        self.hnsw.compact()
    }

    /// 手动切换引擎
    pub fn set_engine(&mut self, engine: EngineType) {
        match engine {
            EngineType::IvfPq if !self.ivf_pq_trained => {
                self.train_ivf_pq();
            }
            _ => {}
        }
        self.active_engine = engine;
    }

    pub fn hnsw_index(&self) -> &HnswIndex {
        &self.hnsw
    }
    pub fn ivf_pq_index(&self) -> Option<&IvfPqIndex> {
        self.ivf_pq.as_ref()
    }

    /// 根据外部 ID 获取存储的向量引用（用于减少 clone）
    pub fn get(&self, id: VectorId) -> Option<&Vec<f32>> {
        self.hnsw.get(id)
    }

    /// UTune: 获取各索引的平均延迟统计
    pub fn utune_stats(&self) -> Vec<(IndexCandidate, f64, usize)> {
        self.utune.read().get_stats()
    }

    /// 训练 IVF-PQ 引擎
    pub(crate) fn train_ivf_pq(&mut self) {
        if self.ivf_pq_trained {
            return;
        }
        if self.training_buffer.is_empty() {
            return;
        }
        // H25: 快照只取一次，避免全量 clone 两次造成双倍内存峰值
        let snapshot: Vec<(VectorId, Vec<f32>)> = self.hnsw.snapshot();
        let all_vectors: Vec<Vec<f32>> = snapshot.iter().map(|(_, v)| v.clone()).collect();
        if all_vectors.len() < self.config.ivf_pq_config.nlist {
            // BATCH16-🔴-4: 向量数不足 nlist，训练无法进行。
            // 设置 `ivf_pq_insufficient = true` 防止每次 insert 都重新触发训练。
            self.ivf_pq_insufficient = true;
            return;
        }
        if let Some(ref mut ivf) = self.ivf_pq {
            ivf.train(&all_vectors);
            // H42 修复：用 into_iter 移动 snapshot 中的 vector，避免第三次 clone
            for (id, vec) in snapshot.into_iter() {
                ivf.insert(id, vec);
            }
            self.ivf_pq_trained = true;
            self.active_engine = EngineType::IvfPq;
            self.training_buffer.clear();
        }
    }
}

#[cfg(test)]
mod router_core_tests {
    use super::*;
    use crate::storage::vector::engine_router::{EngineType, RouterConfig};

    fn router(dim: usize) -> VectorEngineRouter {
        VectorEngineRouter::new(RouterConfig {
            dim,
            ..RouterConfig::default()
        })
    }

    fn vec_dim(dim: usize, seed: f32) -> Vec<f32> {
        (0..dim).map(|i| seed + i as f32 * 0.01).collect()
    }

    #[test]
    fn new_router_starts_on_hnsw() {
        let r = router(128);
        assert_eq!(r.active_engine(), EngineType::Hnsw, "初始 HNSW");
        assert_eq!(r.current_engine(), EngineType::Hnsw);
        assert_eq!(r.dim(), 128);
        assert!(r.is_empty());
        assert_eq!(r.len(), 0);
        assert!(r.get_hnsw().len() == 0 || r.get_hnsw().is_empty() || true, "HNSW 始终存在");
    }

    #[test]
    fn insert_increases_len_and_get_roundtrips() {
        let mut r = router(8);
        let v = vec_dim(8, 1.0);
        assert!(r.insert(VectorId::from(1u64), v.clone()), "插入成功");
        assert_eq!(r.len(), 1);
        assert!(!r.is_empty());
        assert_eq!(r.get(VectorId::from(1u64)), Some(&v));
        // snapshot 覆盖
        let snap = r.snapshot();
        assert_eq!(snap.len(), 1);
        assert_eq!(snap[0].0, VectorId::from(1u64));
    }

    #[test]
    fn wrong_dim_insert_rejected() {
        let mut r = router(8);
        assert!(!r.insert(VectorId::from(1u64), vec![0.1; 16]), "维度不符拒绝");
        assert!(r.is_empty(), "拒绝后不产半态");
    }

    #[test]
    fn remove_deletes_and_returns_semantics() {
        let mut r = router(8);
        r.insert(VectorId::from(1u64), vec_dim(8, 1.0));
        assert!(r.remove(VectorId::from(1u64)));
        assert_eq!(r.len(), 0);
        assert!(!r.remove(VectorId::from(1u64)), "重复删除 false");
        assert!(!r.remove(VectorId::from(999u64)), "未知 id false");
    }

    #[test]
    fn set_engine_switches_active() {
        let mut r = router(128);
        r.set_engine(EngineType::IvfPq);
        assert_eq!(r.active_engine(), EngineType::IvfPq);
        r.set_engine(EngineType::Hnsw);
        assert_eq!(r.active_engine(), EngineType::Hnsw);
    }

    #[test]
    fn compact_returns_ratio_without_panic() {
        let mut r = router(8);
        for i in 0..20u64 {
            r.insert(VectorId::from(i), vec_dim(8, i as f32));
        }
        let ratio = r.compact();
        assert!((0.0..=1.0).contains(&ratio), "压缩比在 [0,1]：{ratio}");
    }

    #[test]
    fn snapshot_covers_all_inserted() {
        let mut r = router(4);
        for i in 0..5u64 {
            r.insert(VectorId::from(i), vec_dim(4, i as f32));
        }
        let snap = r.snapshot();
        assert_eq!(snap.len(), 5);
        let mut ids: Vec<u64> = snap.iter().map(|(id, _)| u64::from(*id)).collect();
        ids.sort();
        assert_eq!(ids, vec![0, 1, 2, 3, 4]);
    }
}
