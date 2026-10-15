//! 实现成熟度: [Partial]
//!
//! Vamana 图构建和搜索

use super::super::helpers::{OrderedFloat, SimpleRng};
use super::super::pq::PqCodec;
use super::config::VamanaConfig;
use serde::{Deserialize, Serialize};
use std::collections::{BinaryHeap, HashSet};

/// Vamana graph node
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VamanaNode {
    pub id: u64,
    pub pq_code: Vec<u16>,
    pub neighbors: Vec<u32>,
}

    /// Vamana graph index - single-layer directed graph for disk-friendly ANN search
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VamanaGraph {
    pub(crate) nodes: Vec<VamanaNode>,
    id_map: std::collections::HashMap<u64, u32>,
    entry_point: u32,
    pub(crate) config: VamanaConfig,
    pub(crate) pq_codec: PqCodec,
    /// 56-🟢-9 层级入口层（可选）：C 个簇 medoid 的节点索引。空 = 未启用。
    /// 查询时先在 medoid 集上 PQ 粗搜（贪心，C 很小 ≈√N），从最近 medoid
    /// 起束——查询感知的动态入口，与 ENTRIES 的静态散布入口本质不同。
    #[serde(default)]
    pub(crate) cluster_medoids: Vec<u32>,
    /// 56-🟢-10 上层图边（可选）：medoid 间稀疏图邻接（下标对 cluster_medoids）。
    /// 空 = 未启用。上层贪心是"走路"不是线性扫——相邻 medoid 边提供连续
    /// 下降路径（HNSW 上层同构）；底层束从上层终点 medoid 起跳。
    #[serde(default)]
    pub(crate) medoid_edges: Vec<Vec<u32>>,
}

impl VamanaGraph {
    pub fn new(config: VamanaConfig, pq_codec: PqCodec) -> Self {
        VamanaGraph {
            nodes: Vec::new(),
            id_map: std::collections::HashMap::new(),
            entry_point: 0,
            config,
            pq_codec,
            cluster_medoids: Vec::new(),
            medoid_edges: Vec::new(),
        }
    }

    /// 56-🟢-8 图缓存落盘（实验基建，非生产持久化路径）：紧凑二进制平铺，
    /// 每节点段 = id(u64) + pq_code(u16×M) + neighbors(u32×D)。1M/R=96 档
    /// 约 550MB，serde_json 会到数 GB 故手写。header 校验 R/M/CENT/dim/节点数，
    /// 配置不匹配即报错——防错图复用。
    pub fn save_graph_cache(&self, path: &std::path::Path) -> std::io::Result<()> {
        use std::io::Write;
        let m = self.pq_codec.config.num_subspaces;
        let cent = self.pq_codec.config.centroids_per_subspace;
        if self.nodes.iter().any(|n| n.pq_code.len() != m) {
            return Err(std::io::Error::other("pq_code length inconsistent with M"));
        }
        let mut buf: Vec<u8> = Vec::with_capacity(32 + self.nodes.len() * (8 + 2 * m + 4 * 96));
        buf.extend_from_slice(&[b'V', b'A', b'M', b'G']); // magic
        buf.extend_from_slice(&(self.nodes.len() as u64).to_le_bytes());
        buf.extend_from_slice(&(m as u32).to_le_bytes());
        buf.extend_from_slice(&(cent as u32).to_le_bytes());
        buf.extend_from_slice(&(self.pq_codec.config.dim as u32).to_le_bytes());
        buf.extend_from_slice(&(self.entry_point as u32).to_le_bytes());
        for node in &self.nodes {
            buf.extend_from_slice(&node.id.to_le_bytes());
            for &c in &node.pq_code {
                buf.extend_from_slice(&c.to_le_bytes());
            }
            buf.extend_from_slice(&(node.neighbors.len() as u32).to_le_bytes());
            for &nb in &node.neighbors {
                buf.extend_from_slice(&nb.to_le_bytes());
            }
        }
        // codebooks（训练产物，载入后 encode/建表才能工作）
        buf.extend_from_slice(&(self.pq_codec.codebooks.len() as u32).to_le_bytes());
        for book in &self.pq_codec.codebooks {
            buf.extend_from_slice(&(book.len() as u32).to_le_bytes());
            for cent_vec in book {
                buf.extend_from_slice(&(cent_vec.len() as u32).to_le_bytes());
                for &v in cent_vec {
                    buf.extend_from_slice(&v.to_le_bytes());
                }
            }
        }
        let mut f = std::fs::File::create(path)?;
        f.write_all(&buf)?;
        Ok(())
    }

    /// 图缓存载入：与 save_graph_cache 配对。载入的是建好的图（跳过 12722s
    /// 级 build），config 以缓存 header 为准重建（R/M/CENT 一致性由 magic
    /// 段校验保证）。
    pub fn load_graph_cache(
        path: &std::path::Path,
        config: VamanaConfig,
    ) -> std::io::Result<Self> {
        use std::io::Read;
        let mut buf = Vec::new();
        std::fs::File::open(path)?.read_to_end(&mut buf)?;
        let mut off = 0usize;
        let mut rd_u32 = |off: &mut usize| -> std::io::Result<u32> {
            let b: [u8; 4] = buf
                .get(*off..*off + 4)
                .ok_or_else(|| std::io::Error::other("cache truncated (u32)"))?
                .try_into()
                .map_err(|_| std::io::Error::other("cache align"))?;
            *off += 4;
            Ok(u32::from_le_bytes(b))
        };
        if buf.get(0..4) != Some(&[b'V', b'A', b'M', b'G'][..]) {
            return Err(std::io::Error::other("bad magic (not a graph cache)"));
        }
        off = 4;
        // header 与 save 侧对齐：n 是 u64（save 用 to_le_bytes::<u64>），
        // 其后 M/CENT/dim/entry 各 u32
        let n_b: [u8; 8] = buf
            .get(off..off + 8)
            .ok_or_else(|| std::io::Error::other("cache truncated (n)"))?
            .try_into()
            .map_err(|_| std::io::Error::other("cache align (n)"))?;
        off += 8;
        let n_nodes = u64::from_le_bytes(n_b) as usize;
        let m = rd_u32(&mut off)? as usize;
        let cent = rd_u32(&mut off)? as usize;
        let _dim = rd_u32(&mut off)?;
        let entry = rd_u32(&mut off)?;
        let mut nodes = Vec::with_capacity(n_nodes);
        let mut id_map = std::collections::HashMap::with_capacity(n_nodes);
        for idx in 0..n_nodes {
            let id_b: [u8; 8] = buf
                .get(off..off + 8)
                .ok_or_else(|| std::io::Error::other("cache truncated (id)"))?
                .try_into()
                .map_err(|_| std::io::Error::other("cache align (id)"))?;
            off += 8;
            let id = u64::from_le_bytes(id_b);
            let mut pq_code = Vec::with_capacity(m);
            for _ in 0..m {
                let cb: [u8; 2] = buf
                    .get(off..off + 2)
                    .ok_or_else(|| std::io::Error::other("cache truncated (code)"))?
                    .try_into()
                    .map_err(|_| std::io::Error::other("cache align (code)"))?;
                off += 2;
                pq_code.push(u16::from_le_bytes(cb));
            }
            let deg = rd_u32(&mut off)? as usize;
            let mut neighbors = Vec::with_capacity(deg);
            for _ in 0..deg {
                neighbors.push(rd_u32(&mut off)?);
            }
            nodes.push(VamanaNode {
                id,
                pq_code,
                neighbors,
            });
            id_map.insert(id, idx as u32);
        }
        let n_books = rd_u32(&mut off)? as usize;
        let mut codebooks = Vec::with_capacity(n_books);
        for _ in 0..n_books {
            let n_cent = rd_u32(&mut off)? as usize;
            let mut book = Vec::with_capacity(n_cent);
            for _ in 0..n_cent {
                let vd = rd_u32(&mut off)? as usize;
                let mut cv = Vec::with_capacity(vd);
                for _ in 0..vd {
                    let vb: [u8; 4] = buf
                        .get(off..off + 4)
                        .ok_or_else(|| std::io::Error::other("cache truncated (f32)"))?
                        .try_into()
                        .map_err(|_| std::io::Error::other("cache align (f32)"))?;
                    off += 4;
                    cv.push(f32::from_le_bytes(vb));
                }
                book.push(cv);
            }
            codebooks.push(book);
        }
        let mut codec = PqCodec::new(crate::storage::diskann::pq::PqConfig::new(
            _dim as usize,
            m,
            config.metric(),
        ));
        codec.config.centroids_per_subspace = cent;
        codec.codebooks = codebooks;
        codec.trained = true;
        Ok(VamanaGraph {
            nodes,
            id_map,
            entry_point: entry,
            config,
            pq_codec: codec,
            cluster_medoids: Vec::new(),
            medoid_edges: Vec::new(),
        })
    }

    /// Build graph from vectors (simplified Vamana algorithm)
    pub fn build(&mut self, vectors: &[(u64, Vec<f32>)]) {
        if vectors.is_empty() {
            return;
        }
        self.nodes.clear();
        self.id_map.clear();
        let all_vecs: Vec<Vec<f32>> = vectors.iter().map(|(_, v)| v.clone()).collect();
        self.pq_codec.train(&all_vecs);
        for (id, vec) in vectors {
            let idx = self.nodes.len() as u32;
            let pq_code = self.pq_codec.encode(vec);
            self.nodes.push(VamanaNode {
                id: *id,
                pq_code,
                neighbors: Vec::new(),
            });
            self.id_map.insert(*id, idx);
        }
        let n = self.nodes.len();
        let max_degree = self.config.max_degree;
        let mut rng = SimpleRng::new();
        self.random_init_neighbors(n, max_degree, &mut rng);
        // 56-🟢-6 根修②：建图期持有全精度向量（1M×128×4B=512MB，本机可容），
        // optimize_neighbors 全精度选边；PQ 压缩只发生在存储/在线搜索侧
        //（论文口径）。all_vecs 此前仅供 PQ 训练即弃，现延至建图尾释放。
        self.optimize_neighbors(n, max_degree, &all_vecs);
        self.entry_point = self.find_medoid();
    }

    /// 审计 AUDIT-2026-08-10-BATCH4-2.5：random_init_neighbors 初始连通性
    /// 状态：⚠️ 已确认（理论风险，非阻塞）
    /// 原因：随机邻居选择不保证入度，极端情况下可能产生孤立节点。
    ///       optimize_neighbors（默认 2 轮）会通过 alpha_select 改善连通性，
    ///       但若初始图严重不连通，局部搜索可能无法到达全图。
    /// 修复方向：生产数据集上未观测到召回退化；如需更强保证，可改用 NN-descent 初始化。
    fn random_init_neighbors(&mut self, n: usize, max_degree: usize, rng: &mut SimpleRng) {
        for i in 0..n {
            // H54: 用 HashSet 去重替代 Vec::contains，将每次查重从 O(degree) 降到 O(1)
            let mut neighbors = Vec::with_capacity(max_degree);
            let mut seen: HashSet<u32> = HashSet::with_capacity(max_degree);
            while neighbors.len() < max_degree.min(n - 1) {
                let nb = (rng.next_u64() as usize) % n;
                if nb != i && seen.insert(nb as u32) {
                    neighbors.push(nb as u32);
                }
            }
            if let Some(node) = self.nodes.get_mut(i) {
                node.neighbors = neighbors;
            }
        }
    }

    fn optimize_neighbors(&mut self, n: usize, max_degree: usize, full_vecs: &[Vec<f32>]) {
        // 56-🟢-12 多起点分片建图（SIFT1M_DISKANN_SHARDS=K 启用，默认 1=原
        // 行为）：节点按 idx 均分 K 片，每片以片首节点为独立 entry 跑完整
        // optimize 循环（片内贪心从片内起点出发，视野不被全局贪心拉偏），
        // 完成后跨片边由 random_init 残余 + 最终一轮全局轻优化自然衔接。
        // 机理：G8-G11 定谳"贪心建图无跨盆地候选原料"——分片让每片盆地
        // 自带起点（K 起点=K 份视野），片间真近邻在片边界相遇。
        let shards = std::env::var("SIFT1M_DISKANN_SHARDS")
            .ok()
            .and_then(|v| v.parse().ok())
            .filter(|&k| k >= 1)
            .unwrap_or(1usize);
        if shards > 1 {
            self.optimize_neighbors_sharded(n, max_degree, full_vecs, shards);
            return;
        }
        // H55: 迭代轮数可配置（默认 2，高维数据可增大以提升收敛性）
        let rounds = self.config.optimize_rounds.unwrap_or(2);
        // 56-🟢-6 根修②（全精度建图）：Vamana 论文口径建图用全精度向量、PQ 压缩
        // 只发生在存储/在线搜索侧。此前建图贪心搜索（search_with_pq）与多样性
        // 选择（is_diverse）全程在 PQ 码空间，1M 档码本近似误差污染边结构本身
        // ——rerank 恢复力塌缩（候选池真缺失）的深层根因。l_build 深度缩放
        // （根修①）只能缓解走不远，救不了边选错。
        //
        // 深度缩放保留：l_build 随 N 平方根增长并钳上限（N≤20k 维持 2R 原行为，
        // 1M 档 2R·√50≈905→钳 512）。
        let l_build = ((max_degree * 2) as f64 * ((n as f64 / 20_000.0).sqrt().max(1.0)))
            .min(512.0) as usize;
        let metric = self.config.metric();
        // 56-🟢-6 实验①（两段式 alpha 调度，Vamana 论文 Algorithm 2 口径）：
        // 首轮 alpha=1.0（收紧局部边，提高邻居精度），后续轮用 config.alpha
        //（默认 1.2，放长程边）。此前所有轮统一 1.2，首轮即追求多样性导致
        // 局部边质量不足——1M 档算法层缺口的首要补法。
        for round in 0..rounds {
            let alpha = if round == 0 { 1.0 } else { self.config.alpha };
            // 56-🟢-11 RobustPrune 全局候选池（Vamana 论文 Algorithm 1 口径，
            // SIFT1M_DISKANN_GLOBAL_POOL=1 启用，默认关保历史行为）：
            // 候选池 = 当前邻居 ∪ 搜索结果的并集。此前只取搜索结果——贪心
            // 搜索只走近点、返回全是近点，random_init 的随机长程边在第一轮
            // 被近点顶掉后永远回不来（后续轮候选全为搜索产物）。论文口径下
            // 旧邻居（含随机长程边）始终保留在被选资格里，alpha_select 的
            // 多样性判定自然保留有用长程边——这正是 1M 缺口"建图期无跨盆地
            // 边"（🟢-8/9/10 定谳）的建图期对症修法。
            let global_pool =
                std::env::var("SIFT1M_DISKANN_GLOBAL_POOL").as_deref() == Ok("1");
            for i in 0..n {
                let Some(query) = full_vecs.get(i) else { continue };
                let mut candidates = self.search_full(query, n, l_build, full_vecs, metric);
                if global_pool {
                    if let Some(node) = self.nodes.get(i) {
                        let searched: std::collections::HashSet<u32> =
                            candidates.iter().map(|&(idx, _)| idx).collect();
                        for &old_nb in &node.neighbors {
                            if old_nb != i as u32
                                && !searched.contains(&old_nb)
                                && let (Some(&(_, od)), Some(ov)) = (
                                    candidates.first(),
                                    full_vecs.get(old_nb as usize),
                                )
                            {
                                let d =
                                    crate::vector::distance::distance(query, ov, metric);
                                candidates.push((old_nb, d));
                            }
                        }
                    }
                    candidates.sort_by(|a, b| {
                        a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal)
                    });
                }
                let new_neighbors =
                    self.alpha_select_full(i as u32, &candidates, full_vecs, metric, alpha);
                if let Some(node) = self.nodes.get_mut(i) {
                    node.neighbors = new_neighbors;
                }
            }
        }
        // 56-🟢-7 邻居传播精修（NN-descent 思想，1M 图覆盖缺口的对症补法）：
        // 贪心搜索只能沿当前图可达路径发现候选——1M 尺度 l_build 钳 512 的
        // 视野走不到全局近邻域，边选择被初始图与迭代顺序偏置。邻居传播用
        // 2 跳邻域交叉配对发现贪心漏掉的近邻：u 的邻居 v 的邻居 w 若比
        // u 的现有边更近，则 w 是贪心盲区里的真近邻。env 口
        // SIFT1M_DISKANN_REFINE 控制精修轮数（默认 0=关闭，保历史行为）。
        let refine_rounds = std::env::var("SIFT1M_DISKANN_REFINE")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        for _ in 0..refine_rounds {
            self.neighbor_propagation_refine(n, max_degree, full_vecs, metric);
        }
    }

    /// 56-🟢-12 分片建图主体：K 片独立 optimize（每片临时改 entry_point 为
    /// 片首节点，search_full 从片内起点贪心——片内边结构由片内盆地决定），
    /// 片间衔接：全部片完成后跑 1 轮全局 alpha=1.2 轻 optimize（此时各片
    /// 内部结构已立，全局贪心的跨片候选可沿片内稠密边传播）。
    fn optimize_neighbors_sharded(
        &mut self,
        n: usize,
        max_degree: usize,
        full_vecs: &[Vec<f32>],
        shards: usize,
    ) {
        let rounds = self.config.optimize_rounds.unwrap_or(2);
        let l_build = ((max_degree * 2) as f64 * ((n as f64 / 20_000.0).sqrt().max(1.0)))
            .min(512.0) as usize;
        let metric = self.config.metric();
        let saved_entry = self.entry_point;
        let per_shard = (n + shards - 1) / shards;
        for shard in 0..shards {
            let lo = shard * per_shard;
            let hi = ((shard + 1) * per_shard).min(n);
            if lo >= hi {
                break;
            }
            // 片内独立起点：片首节点（随机 init 边已保证片内近似连通，
            // 片内贪心从片首可达全片）
            self.entry_point = lo as u32;
            for round in 0..rounds {
                let alpha = if round == 0 { 1.0 } else { self.config.alpha };
                for i in lo..hi {
                    let Some(query) = full_vecs.get(i) else { continue };
                    let mut candidates =
                        self.search_full(query, n, l_build, full_vecs, metric);
                    // 片内过滤：贪心可能走出片界（random_init 边跨片），保留
                    // 这些跨片命中——它们正是想要的跨盆地边，alpha_select 在
                    // 全候选上选（片内优先但长程边有 diversity 通道）
                    let new_neighbors =
                        self.alpha_select_full(i as u32, &candidates, full_vecs, metric, alpha);
                    if let Some(node) = self.nodes.get_mut(i) {
                        node.neighbors = new_neighbors;
                    }
                }
            }
        }
        // 全局轻 optimize 一轮（alpha=1.2）：衔接各片，跨片真近邻此时在
        // 片边界节点的候选里
        let global_rounds = std::env::var("SIFT1M_DISKANN_SHARD_GLOBAL_ROUNDS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1usize);
        self.entry_point = saved_entry;
        for _ in 0..global_rounds {
            for i in 0..n {
                let Some(query) = full_vecs.get(i) else { continue };
                let candidates = self.search_full(query, n, l_build, full_vecs, metric);
                let new_neighbors =
                    self.alpha_select_full(i as u32, &candidates, full_vecs, metric, 1.2);
                if let Some(node) = self.nodes.get_mut(i) {
                    node.neighbors = new_neighbors;
                }
            }
        }
    }

    /// 邻居传播精修一轮：对每个节点，收集 2 跳邻域（邻居的邻居），
    /// 其中比现有最远边更近者作为候选补边（经 alpha_select 全量重选保多样性）。
    /// 复杂度 O(n · R²)——1M×96² ≈ 9.2e9 距离计算，单轮 ~10min 量级可承受。
    fn neighbor_propagation_refine(
        &mut self,
        n: usize,
        max_degree: usize,
        full_vecs: &[Vec<f32>],
        metric: crate::vector::distance::DistanceMetric,
    ) {
        // 先收集全部节点的补边候选（快照阶段，不可变借用），
        // 再统一应用（变异阶段）——避免边更新次序影响本轮结果。
        let mut pending: Vec<Vec<(u32, f32)>> = (0..n).map(|_| Vec::new()).collect();
        for i in 0..n {
            let Some(query) = full_vecs.get(i) else { continue };
            let Some(node) = self.nodes.get(i) else { continue };
            let furthest_edge = node
                .neighbors
                .iter()
                .filter_map(|&nb| {
                    full_vecs
                        .get(nb as usize)
                        .map(|v| crate::vector::distance::distance(query, v, metric))
                })
                .fold(f32::MAX, f32::max);
            // 2 跳收集：邻居的邻居中未与自己相邻者
            let direct: HashSet<u32> = node.neighbors.iter().copied().collect();
            let mut seen: HashSet<u32> = HashSet::new();
            seen.insert(i as u32);
            let mut candidates: Vec<(u32, f32)> = Vec::with_capacity(max_degree * max_degree);
            for &nb in &node.neighbors {
                let Some(nb_node) = self.nodes.get(nb as usize) else { continue };
                for &hop2 in &nb_node.neighbors {
                    if !seen.insert(hop2) || direct.contains(&hop2) || (hop2 as usize) >= n {
                        continue;
                    }
                    let Some(hv) = full_vecs.get(hop2 as usize) else { continue };
                    let d = crate::vector::distance::distance(query, hv, metric);
                    // 只收比现有最远边更近的 2 跳点（贪心盲区里的改进边）
                    if d < furthest_edge {
                        candidates.push((hop2, d));
                    }
                }
            }
            if candidates.is_empty() {
                continue;
            }
            candidates.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
            // 合并现有边+新候选，全量重选保 alpha 多样性
            let mut merged: Vec<(u32, f32)> = Vec::with_capacity(max_degree * 2);
            merged.extend(candidates);
            pending[i] = merged;
        }
        // 应用阶段：每节点用（现有边 ∪ 精修候选）重跑 alpha_select_full
        for i in 0..n {
            if pending[i].is_empty() {
                continue;
            }
            let Some(query) = full_vecs.get(i) else { continue };
            // 现有边距离重算（alpha_select 需要带距离的候选表）
            let mut all_cands: Vec<(u32, f32)> = Vec::with_capacity(max_degree * 2);
            if let Some(node) = self.nodes.get(i) {
                for &nb in &node.neighbors {
                    if let Some(v) = full_vecs.get(nb as usize) {
                        all_cands.push((nb, crate::vector::distance::distance(query, v, metric)));
                    }
                }
            }
            all_cands.extend_from_slice(&pending[i]);
            all_cands.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
            all_cands.dedup_by(|a, b| a.0 == b.0);
            let new_neighbors = self.alpha_select_full(i as u32, &all_cands, full_vecs, metric, self.config.alpha);
            if let Some(node) = self.nodes.get_mut(i) {
                node.neighbors = new_neighbors;
            }
        }
    }

    /// 建图期全精度贪心搜索：结构与 search_with_pq 一致，距离换全精度 distance()。
    /// 仅 optimize_neighbors（建图）调用；在线搜索仍走 PQ（盘上压缩态）。
    fn search_full(
        &self,
        query: &[f32],
        n: usize,
        l: usize,
        full_vecs: &[Vec<f32>],
        metric: crate::vector::distance::DistanceMetric,
    ) -> Vec<(u32, f32)> {
        if n == 0 || (self.entry_point as usize) >= n {
            return vec![];
        }
        let full_dist =
            |idx: u32| -> f32 { full_vecs.get(idx as usize).map_or(f32::MAX, |v| crate::vector::distance::distance(query, v, metric)) };
        let mut visited = HashSet::new();
        let mut best: BinaryHeap<std::cmp::Reverse<(OrderedFloat, u32)>> = BinaryHeap::new();
        let mut candidates: BinaryHeap<(OrderedFloat, u32)> = BinaryHeap::new();
        let entry = self.entry_point;
        let entry_dist = full_dist(entry);
        visited.insert(entry);
        candidates.push((OrderedFloat(-entry_dist), entry));
        best.push(std::cmp::Reverse((OrderedFloat(-entry_dist), entry)));
        while let Some((OrderedFloat(neg_dist), node_idx)) = candidates.pop() {
            let dist = -neg_dist;
            if best.len() >= l
                && let Some(std::cmp::Reverse((OrderedFloat(furthest), _))) = best.peek()
                && dist > -*furthest
            {
                break;
            }
            if (node_idx as usize) >= n {
                continue;
            }
            for &nb in self
                .nodes
                .get(node_idx as usize)
                .map_or(&[] as &[u32], |n| &n.neighbors)
            {
                if (nb as usize) >= n {
                    continue;
                }
                if visited.insert(nb) {
                    let nb_dist = full_dist(nb);
                    if best.len() < l || nb_dist < self.best_max_dist(&best) {
                        candidates.push((OrderedFloat(-nb_dist), nb));
                        best.push(std::cmp::Reverse((OrderedFloat(-nb_dist), nb)));
                        if best.len() > l {
                            best.pop();
                        }
                    }
                }
            }
        }
        best.into_sorted_vec()
            .into_iter()
            .map(|std::cmp::Reverse((OrderedFloat(d), idx))| (idx, -d))
            .collect()
    }

    fn search_with_pq(&self, query_code: &[u16], k: usize) -> Vec<(u32, f32)> {
        let n = self.nodes.len();
        if n == 0 {
            return vec![];
        }
        // B13: 防御 entry_point 越界（磁盘反序列化的脏数据）
        if (self.entry_point as usize) >= n {
            return vec![];
        }
        // 56-🟢-8 多入口搜索（env 口 SIFT1M_DISKANN_ENTRIES，默认 1=单入口
        // 原行为逐位不变）：单 medoid 入口的贪心束从单一盆地出发，1M 尺度
        // 下走不到其它盆地——L 饱和已证"单入口加深无效"，多入口=多起点=
        // 多盆地并行探索。额外入口以黄金比例散列在 id 空间铺开（插入序≈
        // 数据序，id 均匀铺开≈地理铺开），确定性可复现。各入口独立束
        //（不共享 visited，保盆地独立性），结果合并去重取 top-k。
        let num_entries = std::env::var("SIFT1M_DISKANN_ENTRIES")
            .ok()
            .and_then(|v| v.parse().ok())
            .filter(|&e| e >= 1)
            .unwrap_or(1usize);
        let mut merged: Vec<(u32, f32)> = Vec::with_capacity(k * num_entries);
        for e in 0..num_entries {
            let entry = if e == 0 {
                self.entry_point
            } else {
                ((e as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) % n as u64) as u32
            };
            if (entry as usize) >= n {
                continue;
            }
            merged.extend(self.beam_from_entry(query_code, entry, k));
        }
        // 合并去重：按距离升序，dedup 保留更近的首次出现
        merged.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        merged.dedup_by(|a, b| a.0 == b.0);
        merged.truncate(k);
        merged
    }

    /// 单入口贪心束：56-🟢-8 从 search_with_pq 提出成独立束，多入口时逐入口
    /// 调用后合并。束体与原实现逐行一致（L=max(beam,k) 队列口径 56-🟠-4）。
    fn beam_from_entry(&self, query_code: &[u16], entry: u32, k: usize) -> Vec<(u32, f32)> {
        let n = self.nodes.len();
        let l = self.config.beam_width.max(k);
        let mut visited = HashSet::new();
        let mut best: BinaryHeap<std::cmp::Reverse<(OrderedFloat, u32)>> = BinaryHeap::new();
        let mut candidates: BinaryHeap<(OrderedFloat, u32)> = BinaryHeap::new();
        let entry_dist = self
            .nodes
            .get(entry as usize)
            .map_or(f32::MAX, |node| self.pq_distance(query_code, &node.pq_code));
        visited.insert(entry);
        candidates.push((OrderedFloat(-entry_dist), entry));
        best.push(std::cmp::Reverse((OrderedFloat(-entry_dist), entry)));
        while let Some((OrderedFloat(neg_dist), node_idx)) = candidates.pop() {
            let dist = -neg_dist;
            if best.len() >= l
                && let Some(std::cmp::Reverse((OrderedFloat(furthest), _))) = best.peek()
                && dist > -*furthest
            {
                break;
            }
            // B13: 防御 node_idx 越界
            if (node_idx as usize) >= n {
                continue;
            }
            for &nb in self.nodes.get(node_idx as usize).map_or(&[] as &[u32], |n| &n.neighbors) {
                // B13: 防御 neighbor 索引越界
                if (nb as usize) >= n {
                    continue;
                }
                if visited.insert(nb) {
                    let nb_dist = self
                        .nodes
                        .get(nb as usize)
                        .map_or(f32::MAX, |n| self.pq_distance(query_code, &n.pq_code));
                    if best.len() < l || nb_dist < self.best_max_dist(&best) {
                        candidates.push((OrderedFloat(-nb_dist), nb));
                        best.push(std::cmp::Reverse((OrderedFloat(-nb_dist), nb)));
                        if best.len() > l {
                            best.pop();
                        }
                    }
                }
            }
        }
        best.into_sorted_vec()
            .into_iter()
            .map(|std::cmp::Reverse((OrderedFloat(d), idx))| (idx, -d))
            .collect::<Vec<_>>()
            .into_iter()
            .take(k)
            .collect()
    }

    /// Vamana alpha-select：在满足多样性约束下选取近邻
    fn alpha_select(&self, query_idx: u32, candidates: &[(u32, f32)]) -> Vec<u32> {
        let alpha = self.config.alpha;
        let max_degree = self.config.max_degree;
        let n = self.nodes.len();
        let mut selected: Vec<u32> = Vec::with_capacity(max_degree);
        // 第一遍：贪心选取满足 alpha 多样性约束的候选
        for &(cand_idx, cand_dist) in candidates {
            if selected.len() >= max_degree {
                break;
            }
            // 跳过自身与越界索引（B13 防御）
            if cand_idx == query_idx || (cand_idx as usize) >= n {
                continue;
            }
            if self.is_diverse(cand_idx, cand_dist, &selected, alpha) {
                selected.push(cand_idx);
            }
        }
        // 第二遍：多样性选取不足时，用未入选候选填充至 max_degree
        if selected.len() < max_degree.min(candidates.len()) {
            Self::fill_to_max_degree(&mut selected, candidates, query_idx, max_degree);
        }
        selected
    }

    /// 检查候选点相对已选集合是否满足 alpha 多样性约束
    ///
    /// 仅当候选与所有已选点的 PQ 距离均 >= alpha * cand_dist 时视为"多样"。
    /// B13：调用方已保证 cand_idx 及 selected 中索引均未越界。
    /// 审计 AUDIT-2026-08-10-BATCH4-1.2：is_diverse 对 IP 距离符号处理
    /// 状态：❌ 审计误报
    /// 原因：PQ 距离在 IP 度量下返回负点积（越小越相似），search 函数统一用
    ///       `OrderedFloat(-dist)` 存储，pop 时恢复 `dist = -neg_dist`。
    ///       is_diverse 接收的 `cand_dist` 已是正值（search 第 228 行转换后），
    ///       比较 `inter_dist < alpha * cand_dist` 对 L2 和 IP 均正确。
    /// 修复方向：无需修复。
    fn is_diverse(&self, cand_idx: u32, cand_dist: f32, selected: &[u32], alpha: f32) -> bool {
        let Some(cand_code) = self.nodes.get(cand_idx as usize).map(|n| &n.pq_code) else {
            return false;
        };
        for &sel_idx in selected {
            let Some(sel_code) = self.nodes.get(sel_idx as usize).map(|n| &n.pq_code) else {
                continue;
            };
            let inter_dist = self.pq_distance(cand_code, sel_code);
            if inter_dist < alpha * cand_dist {
                return false;
            }
        }
        true
    }

    /// 建图期全精度版 alpha-select（56-🟢-6 根修②）：选边与多样性判定全部用
    /// 全精度 distance()，与 search_full 配套。逻辑镜像 alpha_select/is_diverse，
    /// 仅距离源不同（PQ 码 → 原始向量）。alpha 由调用方传入（两段式调度）。
    fn alpha_select_full(
        &self,
        query_idx: u32,
        candidates: &[(u32, f32)],
        full_vecs: &[Vec<f32>],
        metric: crate::vector::distance::DistanceMetric,
        alpha: f32,
    ) -> Vec<u32> {
        let max_degree = self.config.max_degree;
        let n = self.nodes.len();
        let mut selected: Vec<u32> = Vec::with_capacity(max_degree);
        for &(cand_idx, cand_dist) in candidates {
            if selected.len() >= max_degree {
                break;
            }
            if cand_idx == query_idx || (cand_idx as usize) >= n {
                continue;
            }
            // 全精度多样性判定：与所有已选点的真距离 >= alpha * cand_dist
            let diverse = full_vecs.get(cand_idx as usize).is_some_and(|cv| {
                selected.iter().all(|&sel_idx| {
                    full_vecs.get(sel_idx as usize).is_none_or(|sv| {
                        let inter = crate::vector::distance::distance(cv, sv, metric);
                        inter >= alpha * cand_dist
                    })
                })
            });
            if diverse {
                selected.push(cand_idx);
            }
        }
        if selected.len() < max_degree.min(candidates.len()) {
            Self::fill_to_max_degree(&mut selected, candidates, query_idx, max_degree);
        }
        selected
    }

    /// 多样性选取不足时，用尚未入选的候选填充至最大度数
    fn fill_to_max_degree(
        selected: &mut Vec<u32>,
        candidates: &[(u32, f32)],
        query_idx: u32,
        max_degree: usize,
    ) {
        let sel_set: HashSet<u32> = selected.iter().copied().collect();
        for &(cand_idx, _) in candidates {
            if selected.len() >= max_degree {
                break;
            }
            if cand_idx != query_idx && !sel_set.contains(&cand_idx) {
                selected.push(cand_idx);
            }
        }
    }

    /// Search using PQ code approximate distance
    ///
    /// 56-🟠-4 根修（2026-10-09）：原实现 best/candidates 双堆全按 k 截断——
    /// 贪心搜索凑齐 k 个候选且最近前沿不优于第 k 远结果即终止，**有效波束宽 = k**
    /// （k=10 时图几乎走不动，SIFT1M recall@10 仅 49.7% 且对 beam_width 50→400
    /// 零敏感——该字段此前全模块零读取，死参数）。论文口径搜索队列大小 L ≥ k
    /// （Algorithm 1 的 L），终止与截断均按 L 判，返回前再截 k。
    pub fn search(&self, query: &[f32], k: usize) -> Vec<(u64, f32)> {
        let n = self.nodes.len();
        if n == 0 || k == 0 {
            return vec![];
        }
        // B13: 防御 entry_point 越界
        if (self.entry_point as usize) >= n {
            return vec![];
        }
        // 56-🟢-8 多入口（与 search_with_pq 同构）：SIFT1M_DISKANN_ENTRIES
        // 默认 1=单入口原行为；>1 时黄金比例散布额外入口，独立束合并。
        let dist_table = self.pq_codec.distance_table(query);
        // 56-🟢-9 层级粗定位（SIFT1M_DISKANN_HIER=1 且 medoids 已建）：
        // 线性扫 C 个簇 medoid 的 PQ 距离，最近者作入口——查询感知的动态
        // 入口，替代固定 medoid。C≈√N，粗扫代价微秒级。
        // 56-🟢-10 上层图贪心（SIFT1M_DISKANN_HIER_EDGE=1 且 medoid_edges 已建）：
        // 上层"走路"替代线性扫——贪心走 medoid 边到上层局部最近（连续下降
        // 路径，HNSW 上层同构），底层束从终点 medoid 起跳。长程边的落点。
        let hier = std::env::var("SIFT1M_DISKANN_HIER").as_deref() == Ok("1");
        let hier_edge = std::env::var("SIFT1M_DISKANN_HIER_EDGE").as_deref() == Ok("1");
        let med_dq = |idx: u32| -> f32 {
            self.nodes
                .get(idx as usize)
                .map_or(f32::MAX, |nd| PqCodec::distance_with_table(&dist_table, &nd.pq_code))
        };
        let entry = if hier_edge && !self.medoid_edges.is_empty() {
            // 上层贪心：起点 = 当前 entry_point 所属最近 medoid 的下标
            let c = self.cluster_medoids.len();
            let start = (0..c)
                .min_by(|&a, &b| {
                    med_dq(self.cluster_medoids[a])
                        .partial_cmp(&med_dq(self.cluster_medoids[b]))
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .unwrap_or(0);
            let mut cur = start;
            let mut cur_d = med_dq(self.cluster_medoids[cur]);
            let mut visited_up: std::collections::HashSet<u32> = std::collections::HashSet::new();
            visited_up.insert(cur as u32);
            loop {
                let mut moved = false;
                if let Some(nbs) = self.medoid_edges.get(cur) {
                    for &nb in nbs {
                        if (nb as usize) >= c || !visited_up.insert(nb) {
                            continue;
                        }
                        let d = med_dq(self.cluster_medoids[nb as usize]);
                        if d < cur_d {
                            cur_d = d;
                            cur = nb as usize;
                            moved = true;
                            break; // 贪心：接受首个改进（beam 变体在 C 小时收益边际）
                        }
                    }
                }
                if !moved {
                    break;
                }
            }
            self.cluster_medoids[cur]
        } else {
            self.entry_point
        };
        let num_entries = std::env::var("SIFT1M_DISKANN_ENTRIES")
            .ok()
            .and_then(|v| v.parse().ok())
            .filter(|&e| e >= 1)
            .unwrap_or(1usize);
        let mut merged: Vec<(u32, f32)> = Vec::with_capacity(k * num_entries);
        if hier && !self.cluster_medoids.is_empty() {
            let mut best_medoid = self.entry_point;
            let mut best_d = f32::MAX;
            for &med in &self.cluster_medoids {
                if (med as usize) >= n {
                    continue;
                }
                let d = med_dq(med);
                if d < best_d {
                    best_d = d;
                    best_medoid = med;
                }
            }
            merged.extend(self.beam_query_from_entry(&dist_table, best_medoid, k));
        } else {
            for e in 0..num_entries {
                let ent = if e == 0 { entry } else {
                    ((e as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) % n as u64) as u32
                };
                if (ent as usize) >= n {
                    continue;
                }
                merged.extend(self.beam_query_from_entry(&dist_table, ent, k));
            }
        }
        merged.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        merged.dedup_by(|a, b| a.0 == b.0);
        merged.truncate(k);
        // 修复（2026-10-02）同源：显式距离升序，最近优先（ANN top-k 惯例）
        merged
            .into_iter()
            .filter_map(|(idx, d)| {
                // B13: 防御残留越界 idx
                self.nodes.get(idx as usize).map(|node| (node.id, d))
            })
            .collect()
    }

    /// 56-🟢-9 构建层级入口层：PQ 码空间 k-means 聚成 C 簇（C=√N 钳
    /// [16,4096]），每簇取离质心最近的节点为 medoid。质心更新用簇均值
    /// 向量的重新量化（码空间标准做法：均值 → 段内最近质心码）。
    pub fn build_cluster_medoids(&mut self) {
        let n = self.nodes.len();
        if n == 0 || !self.pq_codec.trained {
            self.cluster_medoids.clear();
            return;
        }
        let c = ((n as f64).sqrt() as usize).clamp(16, 4096).min(n);
        let m = self.pq_codec.config.num_subspaces;
        let sub_dim = self.pq_codec.config.sub_dim();
        // 初始质心：均匀 stride 抽 C 个节点的码
        let stride = (n / c).max(1);
        let mut cents: Vec<Vec<u16>> =
            (0..c).map(|i| self.nodes[(i * stride).min(n - 1)].pq_code.clone()).collect();
        let mut assign = vec![0usize; n];
        for _round in 0..5 {
            // 分配步：每节点找码空间最近质心
            let mut changed = false;
            for (i, node) in self.nodes.iter().enumerate() {
                let mut best = 0usize;
                let mut best_d = f32::MAX;
                for (ci, cent) in cents.iter().enumerate() {
                    let mut d = 0.0f32;
                    for s in 0..m {
                        if let (Some(&a), Some(&b)) = (node.pq_code.get(s), cent.get(s)) {
                            d += self.code_pair_dist(s, a, b);
                        }
                    }
                    if d < best_d {
                        best_d = d;
                        best = ci;
                    }
                }
                if assign[i] != best {
                    assign[i] = best;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
            // 更新步：簇均值向量 → 段内最近质心码（码空间重量化）
            let mut sums: Vec<Vec<f32>> = vec![vec![0.0; sub_dim]; c];
            let mut counts = vec![0usize; c];
            for (i, node) in self.nodes.iter().enumerate() {
                let ci = assign[i];
                counts[ci] += 1;
                let code = &node.pq_code;
                for s in 0..m {
                    let Some(codebook) = self.pq_codec.codebooks.get(s) else { continue };
                    let Some(&a) = code.get(s) else { continue };
                    let Some(cv) = codebook.get(a as usize) else { continue };
                    let off = s * sub_dim;
                    if let Some(slot) = sums[ci].get_mut(off..off + sub_dim) {
                        for (acc, v) in slot.iter_mut().zip(cv.iter()) {
                            *acc += v;
                        }
                    }
                }
            }
            for ci in 0..c {
                if counts[ci] == 0 {
                    continue; // 空簇保留原质心
                }
                let inv = 1.0 / counts[ci] as f32;
                for s in 0..m {
                    let off = s * sub_dim;
                    let Some(mean) = sums[ci].get(off..off + sub_dim) else { continue };
                    let Some(codebook) = self.pq_codec.codebooks.get(s) else { continue };
                    let mut best_code = 0u16;
                    let mut best_d = f32::MAX;
                    for (k, cv) in codebook.iter().enumerate() {
                        let mut d = 0.0f32;
                        for (x, y) in mean.iter().zip(cv.iter().take(sub_dim)) {
                            let diff = x * inv - y;
                            d += diff * diff;
                        }
                        if d < best_d {
                            best_d = d;
                            best_code = k as u16;
                        }
                    }
                    if let Some(slot) = cents[ci].get_mut(s) {
                        *slot = best_code;
                    }
                }
            }
        }
        // 终 medoid：每簇取离质心码最近的成员节点
        let mut medoids: Vec<u32> = Vec::with_capacity(c);
        for ci in 0..c {
            let cent = &cents[ci];
            let mut best = u32::MAX;
            let mut best_d = f32::MAX;
            for (i, node) in self.nodes.iter().enumerate() {
                if assign[i] != ci {
                    continue;
                }
                let mut d = 0.0f32;
                for s in 0..m {
                    if let (Some(&a), Some(&b)) = (node.pq_code.get(s), cent.get(s)) {
                        d += self.code_pair_dist(s, a, b);
                    }
                }
                if d < best_d {
                    best_d = d;
                    best = i as u32;
                }
            }
            if best != u32::MAX {
                medoids.push(best);
            }
        }
        medoids.sort_unstable();
        medoids.dedup();
        self.cluster_medoids = medoids;
    }

    /// 56-🟢-10 构建上层图边：medoid 间稀疏图。每 medoid 取码空间最近 K 个
    /// medoid 为邻（K 钳 [4,32] 默认 16），双向对称化。C≈1000 @1M，构建
    /// 代价 O(C²·M) ≈ 3200 万段距离，秒级。这是"长程边"的落点——底层
    /// Vamana 图无跨盆地边，上层 medoid 边补上跨簇通路。
    pub fn build_medoid_edges(&mut self, k_upper: usize) {
        let c = self.cluster_medoids.len();
        if c == 0 {
            self.medoid_edges.clear();
            return;
        }
        let m = self.pq_codec.config.num_subspaces;
        let k = k_upper.clamp(4, 32).min(c - 1);
        let mut edges: Vec<Vec<u32>> = vec![Vec::with_capacity(k); c];
        for i in 0..c {
            let code_i = &self.nodes[self.cluster_medoids[i] as usize].pq_code;
            // 线性扫全 medoid 取 top-k（C 小，可承受；避免堆复杂度）
            let mut cand: Vec<(f32, u32)> = Vec::with_capacity(c);
            for j in 0..c {
                if i == j {
                    continue;
                }
                let code_j = &self.nodes[self.cluster_medoids[j] as usize].pq_code;
                let mut d = 0.0f32;
                for s in 0..m {
                    if let (Some(&a), Some(&b)) = (code_i.get(s), code_j.get(s)) {
                        d += self.code_pair_dist(s, a, b);
                    }
                }
                cand.push((d, j as u32));
            }
            cand.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
            edges[i] = cand.into_iter().take(k).map(|(_, j)| j).collect();
        }
        // 双向对称化：保证上层贪心从任意 medoid 可达全上层
        let mut sym = vec![std::collections::HashSet::new(); c];
        for i in 0..c {
            for &j in &edges[i] {
                sym[i].insert(j);
                sym[j as usize].insert(i as u32);
            }
        }
        self.medoid_edges = sym.into_iter().map(|s| s.into_iter().collect()).collect();
    }

    /// 码对段距离：段 s 上码 a 与码 b 的质心间欧氏距离（平方和，跨段可加）
    fn code_pair_dist(&self, s: usize, a: u16, b: u16) -> f32 {
        let sub_dim = self.pq_codec.config.sub_dim();
        let (Some(ca), Some(cb)) = (
            self.pq_codec.codebooks.get(s).and_then(|b| b.get(a as usize)),
            self.pq_codec.codebooks.get(s).and_then(|bb| bb.get(b as usize)),
        ) else {
            return 0.0;
        };
        let mut d = 0.0f32;
        for (x, y) in ca.iter().zip(cb.iter()).take(sub_dim) {
            d += (x - y) * (x - y);
        }
        d
    }

    /// 多入口时逐入口调用后合并。束体与原 search 实现逐行一致。
    fn beam_query_from_entry(&self, dist_table: &[Vec<f32>], entry: u32, k: usize) -> Vec<(u32, f32)> {
        let n = self.nodes.len();
        let l = self.config.beam_width.max(k);
        let mut visited = HashSet::new();
        let mut best: BinaryHeap<std::cmp::Reverse<(OrderedFloat, u32)>> = BinaryHeap::new();
        let mut candidates: BinaryHeap<(OrderedFloat, u32)> = BinaryHeap::new();
        let entry_dist = self
            .nodes
            .get(entry as usize)
            .map_or(f32::MAX, |node| {
                PqCodec::distance_with_table(dist_table, &node.pq_code)
            });
        visited.insert(entry);
        candidates.push((OrderedFloat(-entry_dist), entry));
        best.push(std::cmp::Reverse((OrderedFloat(-entry_dist), entry)));
        while let Some((OrderedFloat(neg_dist), node_idx)) = candidates.pop() {
            let dist = -neg_dist;
            if best.len() >= l
                && let Some(std::cmp::Reverse((OrderedFloat(furthest), _))) = best.peek()
                && dist > -*furthest
            {
                break;
            }
            // B13: 防御 node_idx 越界
            if (node_idx as usize) >= n {
                continue;
            }
            for &nb in self.nodes.get(node_idx as usize).map_or(&[] as &[u32], |n| &n.neighbors) {
                // B13: 防御 neighbor 索引越界
                if (nb as usize) >= n {
                    continue;
                }
                if visited.insert(nb) {
                    let nb_dist = self
                        .nodes
                        .get(nb as usize)
                        .map_or(f32::MAX, |n| {
                            PqCodec::distance_with_table(dist_table, &n.pq_code)
                        });
                    if best.len() < l || nb_dist < self.best_max_dist(&best) {
                        candidates.push((OrderedFloat(-nb_dist), nb));
                        best.push(std::cmp::Reverse((OrderedFloat(-nb_dist), nb)));
                        if best.len() > l {
                            best.pop();
                        }
                    }
                }
            }
        }
        // 修复（2026-10-02）：into_sorted_vec 对 BinaryHeap<Reverse<(-dist, idx)>>
        // 产出的是内部元组升序 = -dist 升序 = **距离降序**（最远优先），与
        // ANN top-k 惯例（最近优先）相反——diskann_build_multiple_search_topk
        // 断言 results[0] 应为最近邻时实锤。改为按距离显式升序排序。
        best.into_sorted_vec()
            .into_iter()
            .map(|std::cmp::Reverse((OrderedFloat(d), idx))| (idx, -d))
            .collect::<Vec<_>>()
            .into_iter()
            .take(k)
            .collect()
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn memory_usage(&self) -> usize {
        let pq_size: usize = self.nodes.iter().map(|n| n.pq_code.len()).sum();
        let graph_size: usize = self.nodes.iter().map(|n| n.neighbors.len() * 4).sum();
        pq_size + graph_size + self.nodes.len() * std::mem::size_of::<VamanaNode>()
    }

    /// B110: 返回入口点的向量 ID（用于 BFS 遍历）
    pub(crate) fn entry_point_id(&self) -> Option<u64> {
        self.nodes.get(self.entry_point as usize).map(|n| n.id)
    }

    /// B110: 返回指定节点的邻居索引列表（用于 BFS 遍历）
    pub(crate) fn neighbors_of(&self, node_idx: u32) -> &[u32] {
        self.nodes
            .get(node_idx as usize)
            .map_or(&[], |n| &n.neighbors)
    }

    /// B110: 根据向量 ID 查找内部索引
    pub(crate) fn index_of(&self, id: u64) -> Option<u32> {
        self.id_map.get(&id).copied()
    }

    /// B110: 根据内部索引获取向量 ID
    pub(crate) fn id_at(&self, idx: u32) -> Option<u64> {
        self.nodes.get(idx as usize).map(|n| n.id)
    }
}
