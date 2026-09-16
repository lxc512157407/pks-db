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

/// 分段线性模型 + 新鲜度标志（惰性重训的载体，见 `AerisModel::dirty`）
#[derive(Debug, Clone, Default)]
struct AerisModel {
    segments: Vec<Segment>,
    /// 数据已变但模型未重训——add_block O(1) 只置脏，query_range 首查重训
    dirty: bool,
}

/// Aeris Filter 主结构
///
/// 训练时机（2026-08-28 重设计，plan36 §11.4）：`add_block` 曾每块全量
/// `train()`（O(n)）——在线写入路径（register_block 每 1024 行一块）累计
/// O(n²)，SF=100 lineitem 物化 7 小时的同源病灶。现改为**惰性重训**：
/// 写侧 O(1) 置脏，读侧（query_range/query_point）首次查询付一次 O(n)。
/// 语义逐位不变（查询永远看到含全部已注册块的模型）。`AerisModel` 包
/// `parking_lot::Mutex` 保 Sync（AerisFilter 嵌在 `Arc<Mutex<PaxTable>>`，
/// RefCell 不可用）；锁只护模型读写，重训在锁内做（无并发放大：重训
/// 幂等，竞争者醒来看到干净模型直接用）。
#[derive(Debug)]
pub struct AerisFilter {    model: parking_lot::Mutex<AerisModel>,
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

/// 手动 Clone：Mutex 不 Clone，锁内模型克隆进新锁（块元数据 Vec 各自克隆）
impl Clone for AerisFilter {
    fn clone(&self) -> Self {
        let model = self.model.lock().clone();
        AerisFilter {
            model: parking_lot::Mutex::new(model),
            block_mins: self.block_mins.clone(),
            block_maxs: self.block_maxs.clone(),
            num_blocks: self.num_blocks,
            max_error: self.max_error,
        }
    }
}

impl AerisFilter {
    /// 创建空的 AerisFilter 实例
    ///
    /// 初始状态无任何块和分段模型，需要通过 `build()` 或 `add_block()` 填充数据。
    pub fn new() -> Self {
        AerisFilter {
            model: parking_lot::Mutex::new(AerisModel::default()),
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
        let f = AerisFilter {
            model: parking_lot::Mutex::new(AerisModel::default()),
            block_mins,
            block_maxs,
            num_blocks: num,
            max_error: 2,
        };
        // 一次性构建：急切训练（数据全量在手，无后续追加路径的批量入口）
        let mut m = f.model.lock();
        f.train_locked(&mut m);
        drop(m);
        f
    }

    /// 训练：构建分段线性模型
    ///
    /// B46: 模型使用块的中点 (min+max)/2 而非仅 block_mins，
    /// 因为查询 key 可能落在 [mins[i], maxs[i]] 范围内，
    /// 仅用 mins 训练会导致对靠 maxs 端的 key 预测偏差超过 max_error。
    ///
    /// 调用方须持有 `self.model` 锁（惰性重训在锁内执行）。
    /// 复杂度来自分段训练的边界处理（单段/双段/常规段各自的线性回归），
    /// 分支为数据形状穷举，拆分会割裂训练语义。
    #[allow(clippy::cognitive_complexity)]
    fn train_locked(&self, m: &mut AerisModel) {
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
        m.segments.clear();
        if self.num_blocks < 2 {
            if self.num_blocks == 1 {
                m.segments.push(Segment {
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

        // 贪心分段（每段内误差 ≤ max_error）——从 greedy_segment/segment_exceeds_error/
        // finish_segment 抽平为单层循环（原三 helper 的代码逐位等价，抽平为服务
        // `&self + &mut AerisModel` 拆分）。
        let mut seg_start = 0;
        for i in 1..self.num_blocks {
            // segment_exceeds_error(mid_keys, seg_start, i)
            let need_split = {
                let ks = mid_keys[seg_start];
                let ke = mid_keys[i];
                if (ke - ks).abs() < 1e-9 {
                    false
                } else {
                    let k = (i as f64 - seg_start as f64) / (ke - ks);
                    let b = seg_start as f64 - k * ks;
                    let mut max_err = 0.0f64;
                    for (offset_j, &mk) in mid_keys[seg_start..=i].iter().enumerate() {
                        let j = seg_start + offset_j;
                        let err = (k * mk + b - j as f64).abs();
                        if err > max_err {
                            max_err = err;
                        }
                    }
                    max_err > self.max_error as f64
                }
            };
            if need_split && i > seg_start + 1 {
                // finish_segment(seg_start, i-1)
                let ks = mid_keys[seg_start];
                let ke = mid_keys[i - 1];
                let (k, b) = if (ke - ks).abs() < 1e-9 {
                    (0.0, seg_start as f64)
                } else {
                    let k = ((i - 1) as f64 - seg_start as f64) / (ke - ks);
                    let b = seg_start as f64 - k * ks;
                    (k, b)
                };
                // BugHunt-02: key_start/key_end 取段内所有块的实际 min/max
                let key_start = self.block_mins[seg_start..i].iter().copied().min().unwrap_or(i64::MAX);
                let key_end = self.block_maxs[seg_start..i].iter().copied().max().unwrap_or(i64::MIN);
                m.segments.push(Segment {
                    key_start,
                    key_end,
                    block_start: seg_start,
                    block_end: i - 1,
                    k,
                    b,
                });
                seg_start = i - 1;
            }
        }
        // finish_segment(seg_start, num_blocks-1)（段尾块索引用 i-1 与循环内同式）
        {
            let start = seg_start;
            let end = self.num_blocks - 1;
            let ks = mid_keys[start];
            let ke = mid_keys[end];
            let (k, b) = if (ke - ks).abs() < 1e-9 {
                (0.0, start as f64)
            } else {
                let k = (end as f64 - start as f64) / (ke - ks);
                let b = start as f64 - k * ks;
                (k, b)
            };
            let key_start = self.block_mins[start..=end].iter().copied().min().unwrap_or(i64::MAX);
            let key_end = self.block_maxs[start..=end].iter().copied().max().unwrap_or(i64::MIN);
            m.segments.push(Segment {
                key_start,
                key_end,
                block_start: start,
                block_end: end,
                k,
                b,
            });
        }
        m.dirty = false;
    }

    /// 惰性重训门：模型脏（add_block 后未训）则就地重建。调用方须持锁——
    /// 并发竞争者串行进锁，后到者看到干净模型直接跳过（重训幂等）。
    fn ensure_trained(&self, m: &mut AerisModel) {
        if m.dirty {
            self.train_locked(m);
        }
    }

    /// 范围查询：返回可能包含 [low, high] 的块索引
    ///
    /// BugHunt-02 修复：反转范围 (low > high) 返回空结果。
    pub fn query_range(&self, low: i64, high: i64) -> Vec<usize> {
        // BugHunt-02: 反转范围语义上是空区间，应返回空
        if low > high {
            return Vec::new();
        }

        let mut m = self.model.lock();
        self.ensure_trained(&mut m);
        if m.segments.is_empty() {
            return (0..self.num_blocks).collect();
        }

        let mut result = Vec::new();
        let mut seen = vec![false; self.num_blocks];

        for seg in &m.segments {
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
        // 惰性重训（2026-08-28 重设计）：只置脏，模型在下次 query_range 时重建。
        // 旧版此处每块全量 train()，在线写入（每 1024 行一块）累计 O(n²)——
        // SF=100 lineitem 物化 7 小时的同源病灶（plan36 §11.1/§11.4）。
        self.model.lock().dirty = true;
    }

    /// 返回当前管理的块数量
    pub fn num_blocks(&self) -> usize {
        self.num_blocks
    }
}

#[cfg(test)]
mod aeris_filter_tests {
    use super::*;

    /// 线性块序列：范围查询精确剪枝
    #[test]
    fn linear_blocks_exact_pruning() {
        // 10 块，每块 100 键：[0,99],[100,199],...,[900,999]
        let mins: Vec<i64> = (0..10).map(|i| i * 100).collect();
        let maxs: Vec<i64> = (0..10).map(|i| i * 100 + 99).collect();
        let f = AerisFilter::build(mins, maxs);

        assert_eq!(f.num_blocks(), 10);
        // 点查 550 → 块 5
        assert_eq!(f.query_point(550), vec![5]);
        // 范围 [250, 350] → 块 2([200,299])与块 3([300,399])；块 4 起 400 无交集
        let r = f.query_range(250, 350);
        assert_eq!(r, vec![2, 3]);
        // 全范围 → 全块
        assert_eq!(f.query_range(0, 999).len(), 10);
        // 范围外 → 空
        assert!(f.query_range(2000, 3000).is_empty());
    }

    /// BugHunt-02：反转范围返回空
    #[test]
    fn reversed_range_returns_empty() {
        let f = AerisFilter::build(vec![0, 100], vec![99, 199]);
        assert!(f.query_range(300, 100).is_empty());
    }

    /// B119：mins/maxs 长度不一致截断到短者（不 panic）
    #[test]
    fn inconsistent_lengths_truncate() {
        let f = AerisFilter::build(vec![0, 100, 200], vec![99, 199]);
        assert_eq!(f.num_blocks(), 2, "截断到较短的 maxs");
    }

    /// 无块/单块边界
    #[test]
    fn zero_and_single_block_boundaries() {
        let empty = AerisFilter::build(vec![], vec![]);
        assert_eq!(empty.num_blocks(), 0);
        assert!(empty.query_range(0, 100).is_empty());

        let single = AerisFilter::build(vec![10], vec![20]);
        assert_eq!(single.query_point(15), vec![0]);
        assert!(single.query_point(25).is_empty());
    }

    /// 降序块（k<0）：BUG-FIX 回归——不得漏报
    #[test]
    fn descending_blocks_no_false_negative() {
        // 块键域递减：[900,999],[800,899],...
        let mins: Vec<i64> = (0..5).map(|i| 900 - i as i64 * 100).collect();
        let maxs: Vec<i64> = (0..5).map(|i| 999 - i as i64 * 100).collect();
        let f = AerisFilter::build(mins, maxs);

        // 点查 850 应命中块 1（[800,899]）
        let r = f.query_point(850);
        assert_eq!(r, vec![1], "降序块点查不漏报（k<0 扫描窗口修复）");
    }

    /// 惰性重训：add_block 置脏后查询看到含全部块的模型
    #[test]
    fn lazy_retrain_sees_all_blocks_after_add() {
        let mins: Vec<i64> = (0..4).map(|i| i * 100).collect();
        let maxs: Vec<i64> = (0..4).map(|i| i * 100 + 99).collect();
        let mut f = AerisFilter::build(mins, maxs);

        // 追加块 4: [400,499]
        f.add_block(400, 499);
        assert_eq!(f.num_blocks(), 5);

        // 查询触发重训：550 现在无（>499），450 命中新块
        assert!(f.query_point(550).is_empty());
        assert_eq!(f.query_point(450), vec![4], "新增块对查询可见");
        // 旧块仍正确
        assert_eq!(f.query_point(150), vec![1]);
    }

    /// 重叠块键域：所有重叠块都命中（保守性）
    #[test]
    fn overlapping_blocks_all_reported() {
        // 三块键域互相重叠
        let f = AerisFilter::build(vec![0, 50, 80], vec![100, 150, 200]);
        let r = f.query_point(90);
        assert_eq!(r, vec![0, 1, 2], "90 落在全部三块键域内");
    }

    /// Clone 独立性：克隆后各自演化互不影响
    #[test]
    fn clone_is_independent() {
        let f = AerisFilter::build(vec![0, 100], vec![99, 199]);
        let mut c = f.clone();
        c.add_block(200, 299);
        assert_eq!(c.num_blocks(), 3);
        assert_eq!(f.num_blocks(), 2, "原实例不受克隆演化影响");
        assert_eq!(c.query_point(250), vec![2]);
        assert!(f.query_point(250).is_empty());
    }

    /// 空实例（new）查询回退全集语义
    #[test]
    fn fresh_instance_queries() {
        let f = AerisFilter::new();
        assert_eq!(f.num_blocks(), 0);
        assert!(f.query_range(0, 10).is_empty(), "零块模型无候选");
    }
}
