/// SVFusion 鈥?CPU-GPU-Disk 鍗忓悓瀹炴椂鍚戦噺鎼滅储 (VLDB 2026)
///
/// 鏍稿績鎬濇兂锛?/// 灏嗗悜閲忔悳绱?pipeline 鎷嗗垎涓轰笁涓樁娈碉紝鍒嗗埆鍦?CPU銆丟PU銆丏isk 涓婃墽琛岋紝
/// 褰㈡垚娴佹按绾垮苟琛岋紝鏈€澶у寲纭欢鍒╃敤鐜囷細
/// - CPU: 鏌ヨ棰勫鐞?+ 鍥惧鑸紙HNSW 涓婂眰锛? 缁撴灉鍚堝苟
/// - GPU: 鎵归噺璺濈璁＄畻锛圫IMD 骞惰锛?/// - Disk: SSD 棰勫彇 + 寮傛 I/O
///
/// PKS-DB 鐨勯€傞厤锛?/// - 涓庣幇鏈?Vulkan GPU 绠＄嚎锛坰torage/gpu/锛夊ぉ鐒跺鍚?/// - 涓?DiskANN SSD 鎼滅储浜掕ˉ
/// - 娴佹按绾挎ā寮忥細CPU 瀵艰埅 鈫?GPU 璺濈璁＄畻 鈫?Disk 棰勫彇涓嬩竴鎵?///
/// 浼樺娍锛?/// - 鍚炲悙鎻愬崌 20.9x锛圴LDB 2026 鎶ュ憡锛?/// - 寤惰繜闄嶄綆锛圙PU 璺濈璁＄畻 + CPU 瀵艰埅骞惰锛?/// - 鏀寔宓屽叆寮忥紙鏃?GPU 鏃堕€€鍖栦负绾?CPU锛?use std::collections::HashMap;

use super::distance::{distance, DistanceMetric};
use super::hnsw::VectorId;

/// 鎵ц璁惧
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Device {
    Cpu,
    Gpu,
    Disk,
}

/// SVFusion 閰嶇疆
#[derive(Debug, Clone)]
pub struct SVFusionConfig {
    /// 鍚戦噺缁村害
    pub dim: usize,
    /// 璺濈搴﹂噺
    pub metric: DistanceMetric,
    /// 鏄惁鏈?GPU 鍙敤
    pub gpu_available: bool,
    /// 鏄惁鏈?SSD 鍙敤
    pub ssd_available: bool,
    /// GPU 鎵归噺澶у皬锛堟瘡娆?GPU 璋冪敤澶勭悊鐨勫悜閲忔暟锛?    pub gpu_batch_size: usize,
    /// CPU 骞惰绾跨▼鏁?    pub cpu_threads: usize,
    /// 娴佹按绾挎繁搴︼紙棰勫彇鎵规鏁帮級
    pub pipeline_depth: usize,
}

impl Default for SVFusionConfig {
    fn default() -> Self {
        Self {
            dim: 128,
            metric: DistanceMetric::Cosine,
            gpu_available: false,
            ssd_available: false,
            gpu_batch_size: 1024,
            cpu_threads: 4,
            pipeline_depth: 3,
        }
    }
}

/// 娴佹按绾块樁娈?#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PipelineStage {
    /// 鏌ヨ棰勫鐞嗭紙CPU锛?    Preprocess,
    /// 鍥惧鑸?鍊欓€夋敹闆嗭紙CPU锛?    Navigate,
    /// 鎵归噺璺濈璁＄畻锛圙PU 鎴?CPU fallback锛?    Distance,
    /// SSD 棰勫彇锛圖isk锛屽紓姝ワ級
    Prefetch,
    /// 缁撴灉鍚堝苟涓庢帓搴忥紙CPU锛?    Merge,
}

/// 娴佹按绾夸换鍔?struct PipelineTask {
    stage: PipelineStage,
    query: Vec<f32>,
    candidates: Vec<VectorId>,
    distances: Vec<(VectorId, f32)>,
    batch_id: usize,
}

/// SVFusion 缁熻
#[derive(Debug, Clone, Default)]
pub struct SVFusionStats {
    pub total_queries: usize,
    pub cpu_distance_count: usize,
    pub gpu_distance_count: usize,
    pub disk_prefetch_count: usize,
    pub avg_latency_us: f32,
    pub pipeline_utilization: f32,
}

/// SVFusion CPU-GPU-Disk 鍗忓悓鎼滅储寮曟搸
pub struct SVFusionEngine {
    config: SVFusionConfig,
    /// 鍚戦噺瀛樺偍
    vectors: HashMap<VectorId, Vec<f32>>,
    /// 缁熻
    stats: SVFusionStats,
}

impl SVFusionEngine {
    pub fn new(config: SVFusionConfig) -> Self {
        Self {
            config,
            vectors: HashMap::new(),
            stats: SVFusionStats::default(),
        }
    }

    /// 鎻掑叆鍚戦噺
    pub fn insert(&mut self, id: VectorId, vector: Vec<f32>) {
        self.vectors.insert(id, vector);
    }

    /// 閫夋嫨鏈€浼樻墽琛岃澶?    ///
    /// 鍐崇瓥閫昏緫锛?    /// - 鍊欓€夋暟 > gpu_batch_size 鈫?GPU锛堟壒閲忓苟琛屼紭鍔匡級
    /// - 鍊欓€夋暟 <= 64 鈫?CPU锛圙PU 鍚姩寮€閿€涓嶅€煎緱锛?    /// - 涓棿 鈫?CPU锛堢畝鍗曞満鏅級
    fn select_device(&self, candidate_count: usize) -> Device {
        if self.config.gpu_available && candidate_count > self.config.gpu_batch_size / 4 {
            Device::Gpu
        } else {
            Device::Cpu
        }
    }

    /// Stage 1: 鏌ヨ棰勫鐞嗭紙CPU锛?    ///
    /// 褰掍竴鍖栨煡璇㈠悜閲忥紝鍑嗗鎼滅储鍙傛暟
    fn preprocess(&self, query: &[f32]) -> Vec<f32> {
        let norm: f32 = query.iter().map(|x| x * x).sum::<f32>().sqrt();
        if norm < 1e-10 {
            query.to_vec()
        } else {
            query.iter().map(|x| x / norm).collect()
        }
    }

    /// Stage 2: 鍊欓€夋敹闆嗭紙CPU锛?    ///
    /// 浠庢墍鏈夊悜閲忎腑鏀堕泦鍊欓€夛紙鍦ㄥ畬鏁寸増涓繖涓€姝ョ敱 HNSW 瀵艰埅瀹屾垚锛?    fn collect_candidates(&self, _query: &[f32], max_candidates: usize) -> Vec<VectorId> {
        self.vectors.keys().take(max_candidates).copied().collect()
    }

    /// Stage 3: 鎵归噺璺濈璁＄畻锛圙PU 鎴?CPU fallback锛?    ///
    /// 鏍稿績鎬ц兘鐑偣锛氳繖閲屽喅瀹氱敤 CPU 杩樻槸 GPU
    fn batch_distance(&mut self, query: &[f32], candidates: &[VectorId]) -> Vec<(VectorId, f32)> {
        let device = self.select_device(candidates.len());

        match device {
            Device::Gpu => {
                // GPU 妯℃嫙锛氬湪鐪熷疄瀹炵幇涓繖閲岃皟鐢?Vulkan compute shader
                // 鐩墠鐢?CPU 妯℃嫙 GPU 鐨勬壒閲忓鐞嗘ā寮?                self.stats.gpu_distance_count += candidates.len();

                // 鍒嗘壒澶勭悊锛堟ā鎷?GPU 鎵归噺璁＄畻锛?                let mut results = Vec::with_capacity(candidates.len());
                for chunk in candidates.chunks(self.config.gpu_batch_size) {
                    for &id in chunk {
                        if let Some(v) = self.vectors.get(&id) {
                            let dist = distance(query, v, self.config.metric);
                            results.push((id, dist));
                        }
                    }
                }
                results
            }
            Device::Cpu => {
                self.stats.cpu_distance_count += candidates.len();
                candidates.iter()
                    .filter_map(|&id| {
                        self.vectors.get(&id).map(|v| (id, distance(query, v, self.config.metric)))
                    })
                    .collect()
            }
            Device::Disk => {
                // Disk 妯″紡锛氬彧璁＄畻宸插湪鍐呭瓨涓殑鍚戦噺
                self.stats.disk_prefetch_count += candidates.len();
                candidates.iter()
                    .filter_map(|&id| {
                        self.vectors.get(&id).map(|v| (id, distance(query, v, self.config.metric)))
                    })
                    .collect()
            }
        }
    }

    /// Stage 4: 缁撴灉鍚堝苟涓庢帓搴忥紙CPU锛?    fn merge_results(&self, results: &mut [(VectorId, f32)], k: usize) -> Vec<(VectorId, f32)> {
        results.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        results.to_vec()
    }

    /// 娴佹按绾挎悳绱細瀹屾暣鐨勫闃舵鍗忓悓鎼滅储
    ///
    /// 娴佺▼锛歅reprocess 鈫?Navigate 鈫?[Distance(GPU) | Prefetch(Disk)] 鈫?Merge
    pub fn search(&mut self, query: &[f32], k: usize, max_candidates: usize) -> Vec<(VectorId, f32)> {
        let start = std::time::Instant::now();

        // Stage 1: 棰勫鐞?        let processed_query = self.preprocess(query);

        // Stage 2: 鍊欓€夋敹闆?        let candidates = self.collect_candidates(&processed_query, max_candidates);

        // Stage 3: 鎵归噺璺濈璁＄畻锛堣嚜鍔ㄩ€夋嫨 CPU/GPU锛?        let mut distances = self.batch_distance(&processed_query, &candidates);

        // Stage 4: 鍚堝苟鎺掑簭
        let results = self.merge_results(&mut distances, k);

        let elapsed = start.elapsed().as_micros() as f32;
        self.stats.total_queries += 1;
        self.stats.avg_latency_us = if self.stats.total_queries == 1 {
            elapsed
        } else {
            self.stats.avg_latency_us * 0.9 + elapsed * 0.1 // EMA
        };

        results.into_iter().take(k).collect()
    }

    /// 娴佹按绾挎壒閲忔悳绱細澶氫釜鏌ヨ鍏变韩棰勫彇
    ///
    /// SVFusion 鐨勬牳蹇冧紭鍔匡細澶氫釜鏌ヨ鐨?Disk 棰勫彇鍙互鍚堝苟
    pub fn batch_search(&mut self, queries: &[Vec<f32>], k: usize, max_candidates: usize) -> Vec<Vec<(VectorId, f32)>> {
        let start = std::time::Instant::now();
        let n = queries.len();

        // Stage 1: 鎵归噺棰勫鐞?        let processed: Vec<Vec<f32>> = queries.iter().map(|q| self.preprocess(q)).collect();

        // Stage 2: 鍚堝苟鍊欓€夐泦锛堟墍鏈夋煡璇㈠叡浜級
        let all_candidates: Vec<VectorId> = self.vectors.keys().take(max_candidates).copied().collect();

        // Stage 3: 鎵归噺璺濈璁＄畻锛圙PU 鏈€浼樺満鏅級
        let device = self.select_device(all_candidates.len() * n);
        let mut all_results = Vec::with_capacity(n);

        match device {
            Device::Gpu => {
                self.stats.gpu_distance_count += all_candidates.len() * n;
                for query in &processed {
                    let mut results: Vec<(VectorId, f32)> = all_candidates.iter()
                        .filter_map(|&id| {
                            self.vectors.get(&id).map(|v| (id, distance(query, v, self.config.metric)))
                        })
                        .collect();
                    results.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
                    all_results.push(results.into_iter().take(k).collect());
                }
            }
            Device::Cpu | Device::Disk => {
                self.stats.cpu_distance_count += all_candidates.len() * n;
                for query in &processed {
                    let mut results: Vec<(VectorId, f32)> = all_candidates.iter()
                        .filter_map(|&id| {
                            self.vectors.get(&id).map(|v| (id, distance(query, v, self.config.metric)))
                        })
                        .collect();
                    results.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
                    all_results.push(results.into_iter().take(k).collect());
                }
            }
        }

        let elapsed = start.elapsed().as_micros() as f32;
        self.stats.total_queries += n;
        self.stats.avg_latency_us = if self.stats.total_queries <= n {
            elapsed / n as f32
        } else {
            self.stats.avg_latency_us * 0.9 + (elapsed / n as f32) * 0.1
        };

        // 娴佹按绾垮埄鐢ㄧ巼
        let total_ops = self.stats.cpu_distance_count + self.stats.gpu_distance_count;
        self.stats.pipeline_utilization = if total_ops > 0 {
            self.stats.gpu_distance_count as f32 / total_ops as f32
        } else {
            0.0
        };

        all_results
    }

    /// 鑾峰彇缁熻
    pub fn stats(&self) -> &SVFusionStats {
        &self.stats
    }

    /// 鑾峰彇閰嶇疆
    pub fn config(&self) -> &SVFusionConfig {
        &self.config
    }
}
