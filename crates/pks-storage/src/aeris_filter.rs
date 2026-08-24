//! Aeris Filter — 自适应范围过滤器
//!
//! 基于 SIGMOD 2026 论文 "A Strongly and Monotonically Adaptive Range Filter"
//! 核心：分段线性模型 y = k*x + b，将 key 值映射到块索引
//! 查询时用模型预测候选块，跳过不可能包含目标值的块
//!
//! 实现成熟度: [Partial]

/// 分段线性模型
#[derive(Debug, Clone)]
struct Segment {
    /// 段的 key 范围
    key_start: i64,
    key_end: i64,
    /// 对应的块索引范围
    block_start: usize,
    block_end: usize,
    /// 线性参数: block = k * key + b
    k: f64,
    b: f64,
}

/// Aeris Filter 主结构
#[derive(Debug, Clone)]
pub struct AerisFilter {
    segments: Vec<Segment>,
    block_mins: Vec<i64>,
    block_maxs: Vec<i64>,
    num_blocks: usize,
    /// 自适应：查询误差超过此值时插入新段
    max_error: usize,
}

impl Default for AerisFilter {
    fn default() -> Self {
        Self::new()
    }
}

impl AerisFilter {
    /// 创建空的 AerisFilter 实例
    ///
    /// 初始状态无任何块和分段模型，需要通过 `build()` 或 `add_block()` 填充数据。
    pub fn new() -> Self {
        AerisFilter {
            segments: Vec::new(),
            block_mins: Vec::new(),
            block_maxs: Vec::new(),
            num_blocks: 0,
            max_error: 2,
        }
    }

    /// 从块元数据构建
    ///
    /// B119: 校验 block_mins 和 block_maxs 长度一致性，防止索引越界 panic
    pub fn build(mut block_mins: Vec<i64>, mut block_maxs: Vec<i64>) -> Self {
        if block_mins.len() != block_maxs.len() {
            tracing::warn!(
                "B121: block_mins.len()={} inconsistent with block_maxs.len()={}, truncating to the shorter",
                block_mins.len(),
                block_maxs.len()
            );
            let min_len = block_mins.len().min(block_maxs.len());
            block_mins.truncate(min_len);
            block_maxs.truncate(min_len);
        }
        let num = block_mins.len();
        let mut f = AerisFilter {
            segments: Vec::new(),
            block_mins,
            block_maxs,
            num_blocks: num,
            max_error: 2,
        };
        f.train();
        f
    }

    /// 训练：构建分段线性模型
    ///
    /// B46: 模型使用块的中点 (min+max)/2 而非仅 block_mins，
    /// 因为查询 key 可能落在 [mins[i], maxs[i]] 范围内，
    /// 仅用 mins 训练会导致对靠 maxs 端的 key 预测偏差超过 max_error。
    fn train(&mut self) {
        // B120: 校验内部数据一致性，防止 num_blocks 与实际数组长度不匹配导致越界
        let mins_len = self.block_mins.len();
        let maxs_len = self.block_maxs.len();
        if mins_len != maxs_len || self.num_blocks > mins_len {
            tracing::error!(
                num_blocks = self.num_blocks,
                mins_len,
                maxs_len,
                "B120: AerisFilter internal data inconsistent, skipping training"
            );
            return;
        }
        self.segments.clear();
        if self.num_blocks < 2 {
            if self.num_blocks == 1 {
                self.segments.push(Segment {
                    key_start: self.block_mins[0],
                    key_end: self.block_maxs[0],
                    block_start: 0,
                    block_end: 0,
                    k: 0.0,
                    b: 0.0,
                });
            }
            return;
        }

        // B46: 计算每个块的代表 key（中点），用于训练模型
        let mid_keys: Vec<f64> = (0..self.num_blocks)
            .map(|i| (self.block_mins[i] as f64 + self.block_maxs[i] as f64) / 2.0)
            .collect();

        self.greedy_segment(&mid_keys);
    }

    /// 贪心分段：每段内误差不超过 max_error
    fn greedy_segment(&mut self, mid_keys: &[f64]) {
        let mut seg_start = 0;
        for i in 1..self.num_blocks {
            let need_split = self.segment_exceeds_error(mid_keys, seg_start, i);
            if need_split && i > seg_start + 1 {
                self.finish_segment(mid_keys, seg_start, i - 1);
                seg_start = i - 1;
            }
        }
        self.finish_segment(mid_keys, seg_start, self.num_blocks - 1);
    }

    /// 检查 [seg_start, i] 段的线性拟合误差是否超过 max_error
    fn segment_exceeds_error(&self, mid_keys: &[f64], seg_start: usize, i: usize) -> bool {
        let ks = mid_keys[seg_start];
        let ke = mid_keys[i];
        if (ke - ks).abs() < 1e-9 {
            return false;
        }
        let k = (i as f64 - seg_start as f64) / (ke - ks);
        let b = seg_start as f64 - k * ks;
        let mut max_err = 0.0f64;
        for (offset_j, &mk) in mid_keys[seg_start..=i].iter().enumerate() {
            let j = seg_start + offset_j;
            let predicted = k * mk + b;
            let err = (predicted - j as f64).abs();
            if err > max_err {
                max_err = err;
            }
        }
        max_err > self.max_error as f64
    }

    fn finish_segment(&mut self, mid_keys: &[f64], start: usize, end: usize) {
        let ks = mid_keys[start];
        let ke = mid_keys[end];
        let (k, b) = if (ke - ks).abs() < 1e-9 {
            (0.0, start as f64)
        } else {
            let k = (end as f64 - start as f64) / (ke - ks);
            let b = start as f64 - k * ks;
            (k, b)
        };
        // BugHunt-02: key_start/key_end 应取段内所有块的实际 min/max，
        // 而非假设块按升序排列（block_mins[start] 和 block_maxs[end]）。
        let key_start = self.block_mins[start..=end]
            .iter()
            .copied()
            .min()
            .unwrap_or(i64::MAX);
        let key_end = self.block_maxs[start..=end]
            .iter()
            .copied()
            .max()
            .unwrap_or(i64::MIN);
        self.segments.push(Segment {
            key_start,
            key_end,
            block_start: start,
            block_end: end,
            k,
            b,
        });
    }

    /// 范围查询：返回可能包含 [low, high] 的块索引
    ///
    /// BugHunt-02 修复：反转范围 (low > high) 返回空结果。
    pub fn query_range(&self, low: i64, high: i64) -> Vec<usize> {
        // BugHunt-02: 反转范围语义上是空区间，应返回空
        if low > high {
            return Vec::new();
        }
        if self.segments.is_empty() {
            return (0..self.num_blocks).collect();
        }

        let mut result = Vec::new();
        let mut seen = vec![false; self.num_blocks];

        for seg in &self.segments {
            // 快速排除段
            if seg.key_end < low || seg.key_start > high {
                continue;
            }

            // 用模型预测起始块
            let pred_low = (seg.k * low as f64 + seg.b) as i64;
            let pred_high = (seg.k * high as f64 + seg.b) as i64;

            // BUG-FIX: 降序块（k<0）时 pred_low > pred_high，导致 scan_start > scan_end
            // 循环不执行，所有应命中的块全部漏报（假阴性）。取 min/max 保证扫描窗口
            // 始终覆盖 [pred_min - err, pred_max + err]。
            let pred_min = pred_low.min(pred_high);
            let pred_max = pred_low.max(pred_high);

            let scan_start = (pred_min.max(0) as usize)
                .saturating_sub(self.max_error)
                .max(seg.block_start);
            // BugHunt-R2 FIX: 使用 saturating_add(1) 防止 pred_max == i64::MAX 时
            // (pred_max.max(0) + 1) 算术溢出 panic
            let scan_end = ((pred_max.max(0).saturating_add(1)) as usize + self.max_error)
                .min(seg.block_end + 1)
                .min(self.num_blocks);

            // 访问多个数组（seen/block_maxs/block_mins），保留索引循环更清晰
            #[allow(clippy::needless_range_loop)]
            for idx in scan_start..scan_end {
                if !seen[idx] && self.block_maxs[idx] >= low && self.block_mins[idx] <= high {
                    seen[idx] = true;
                    result.push(idx);
                }
            }
        }

        result
    }

    /// 单点查询
    pub fn query_point(&self, key: i64) -> Vec<usize> {
        self.query_range(key, key)
    }

    /// 添加新块（增量更新，自动重建模型）
    pub fn add_block(&mut self, min_key: i64, max_key: i64) {
        self.block_mins.push(min_key);
        self.block_maxs.push(max_key);
        self.num_blocks += 1;
        // 重建模型（分段线性拟合是 O(n)，非常快）
        self.train();
    }

    /// 返回当前管理的块数量
    pub fn num_blocks(&self) -> usize {
        self.num_blocks
    }
}
