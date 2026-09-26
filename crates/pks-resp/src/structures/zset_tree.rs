use super::*;
/// 单棵树：**分块有序表**（plan56 P1 结构化解）。不变式：
/// - 块内按 zset_cmp 有序；块间严格有序（块 i 末元素 < 块 i+1 首元素）；
/// - 除 total==0 时保留单个空块外，块非空；
/// - total 与块内元素总数一致。
/// member 唯一（去重不变式由建树源 zset_load 合并读 + 增量 remove→insert
/// 共同保证）。读侧持 Arc<ZsetTree> 快照（不可变视图），写侧两层成本：
/// 独占（无读者持快照）→ 原地单块增删；有读者在途 → 深拷贝换新条目。
/// pub 面：example 基准（plan47 W3 惯例）经 zset_sorted_view 持快照；
/// 字段消费全部在 crate 内（pub(crate)），公开面只许经方法。
#[derive(Clone)]
pub struct ZsetTree {
    pub(crate) chunks: Vec<Vec<(f64, Vec<u8>)>>,
    pub(crate) total: usize,
}

impl ZsetTree {
    /// 从全序扁平表构建（调用方保证已按 zset_cmp 排序）
    pub(crate) fn from_sorted_flat(items: Vec<(f64, Vec<u8>)>) -> Self {
        let total = items.len();
        let mut chunks: Vec<Vec<_>> = Vec::with_capacity(total / TREE_CHUNK_TARGET + 1);
        for c in items.chunks(TREE_CHUNK_TARGET) {
            chunks.push(c.to_vec());
        }
        if chunks.is_empty() {
            chunks.push(Vec::new());
        }
        ZsetTree { chunks, total }
    }

    /// 全量物化（O(N)——懒落盘一次性/测试比对用；查询路径不走此函数）
    pub(crate) fn flatten(&self) -> Vec<(f64, Vec<u8>)> {
        let mut out = Vec::with_capacity(self.total);
        for c in &self.chunks {
            out.extend_from_slice(c);
        }
        out
    }

    /// 定位 target 的归属块：首个"末元素 >= target"的块；全 Less 落最后块。
    fn chunk_idx_for(&self, target: &(f64, Vec<u8>)) -> usize {
        let pp = self.chunks.partition_point(|c| match c.last() {
            // 空块只出现在 total==0 的唯一首块，视为 Less
            None => true,
            Some(last) => zset_cmp(last, target) == std::cmp::Ordering::Less,
        });
        pp.min(self.chunks.len() - 1)
    }

    /// 原地插入（含超限分裂）。维护全部不变式。
    fn insert_pair(&mut self, pair: (f64, Vec<u8>)) {
        let ci = self.chunk_idx_for(&pair);
        let c = &mut self.chunks[ci];
        let pos = c.partition_point(|it| zset_cmp(it, &pair) == std::cmp::Ordering::Less);
        c.insert(pos, pair);
        self.total += 1;
        if c.len() > TREE_CHUNK_TARGET * 2 {
            let mid = c.len() / 2;
            let tail = c.split_off(mid);
            self.chunks.insert(ci + 1, tail);
        }
    }

    /// 原地删除（member 唯一 → 定位唯一）。块清空即摘块（保单块时除外）。
    fn remove_pair(&mut self, target: &(f64, Vec<u8>)) {
        let ci = self.chunk_idx_for(target);
        if let Ok(p) = self.chunks[ci].binary_search_by(|it| zset_cmp(it, target)) {
            self.chunks[ci].remove(p);
            self.total -= 1;
            if self.chunks[ci].is_empty() && self.chunks.len() > 1 {
                self.chunks.remove(ci);
            }
        }
    }

    /// 区间收集（谓词与 score_in_range/zset_range_view 逐字一致；in_lo /
    /// in_hi 在全序上单调 → 整块跳过 + 块内二分 + 越上界提前终止）。
    pub(crate) fn collect_range(&self, min: (f64, bool), max: (f64, bool)) -> Vec<(f64, Vec<u8>)> {
        let in_lo = |s: f64| if min.1 { s > min.0 } else { s >= min.0 };
        let in_hi = |s: f64| if max.1 { s < max.0 } else { s <= max.0 };
        let mut out: Vec<(f64, Vec<u8>)> = Vec::new();
        for c in &self.chunks {
            let Some(last) = c.last() else { continue };
            if !in_lo(last.0) {
                continue; // 整块都在下界之前（未到起点）
            }
            let from = c.partition_point(|it| !in_lo(it.0));
            for it in &c[from..] {
                if !in_hi(it.0) {
                    return out; // 越上界：提前终止（LIMIT 友好）
                }
                out.push((it.0, it.1.clone()));
            }
        }
        out
    }

    /// 全局秩切片 [start, stop_ex)：跨块收集，只物化切片本身。
    pub(crate) fn rank_slice(&self, start: usize, stop_ex: usize) -> Vec<(f64, Vec<u8>)> {
        let mut out = Vec::with_capacity(stop_ex.saturating_sub(start));
        let mut base = 0usize;
        for c in &self.chunks {
            let cend = base + c.len();
            if cend <= start {
                base = cend;
                continue;
            }
            if base >= stop_ex {
                break;
            }
            let from = start.max(base) - base;
            let to = stop_ex.min(cend) - base;
            out.extend_from_slice(&c[from..to]);
            base = cend;
        }
        out
    }

    /// 全局秩定位（ZRANK/ZREVRANK 树路径）：块前缀和 + 块内二分，
    /// O(log N)。target 的 score 必须与树内位模式一致（member key 事实源
    /// 读出的 f64 bits 与树建源同源，位精确）。None = 树内无此对（调用方
    /// 保守退化全量路径裁决）。
    pub(crate) fn rank_of(&self, target: &(f64, Vec<u8>)) -> Option<usize> {
        let ci = self.chunk_idx_for(target);
        let pos = self.chunks[ci].binary_search_by(|it| zset_cmp(it, target)).ok()?;
        let base: usize = self.chunks[..ci].iter().map(|c| c.len()).sum();
        Some(base + pos)
    }
}

/// 树分片桶数（2 的幂，独立哈希于 REGISTRY_SHARDS——同一把锁池会导致
/// 不同 key 的树查询与点写互相排队）
pub(crate) const TREE_SHARD_COUNT: usize = 64;

/// 树分片：身份 → Arc<树>。读侧 clone Arc 后立刻放锁（不可变快照视图）；
/// 写侧（建树/增量/失效）短临界区换条目。
pub(crate) struct TreeShard {
    pub(crate) map: parking_lot::RwLock<HashMap<TreeIdent, std::sync::Arc<ZsetTree>>>,
}

/// 树分片池（TreeIdent 含 Arc 非 const-constructible，走 LazyLock 一次性
/// 初始化；REGISTRY_SHARDS 的 inline const 手法在此不适用）
pub(crate) static TREE_SHARDS: std::sync::LazyLock<[TreeShard; TREE_SHARD_COUNT]> =
    std::sync::LazyLock::new(|| {
        std::array::from_fn(|_| TreeShard {
            map: parking_lot::RwLock::new(HashMap::new()),
        })
    });

/// 树分片下标（FNV-1a：ns + user_key；tag 恒 TAG_ZSET 不进键）
pub(crate) fn tree_shard_index(ns: &str, key: &[u8]) -> usize {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in ns.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    for b in key {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    (h % TREE_SHARD_COUNT as u64) as usize
}

/// 与 zset_load 相同的排序 comparator（total_cmp 的 -0.0/+0.0/NaN 定序 +
/// member 字节序 tiebreak）——树内序与全量路径序必须逐位一致。
/// 注：zset_load 现用的是 partial_cmp().unwrap_or(Equal)——NaN 在该序下
/// 抖动（NaN 与任意比较 = Equal），树路径用 total_cmp 把 NaN 定在 +inf 侧
/// ——两序在**无 NaN 数据**上逐位一致（fuzz 验证）；RESP 层 ZADD 已拒
/// NaN score（parse 层不会产生），差异面为空。若未来放开 NaN 入树，
/// 需两序统一（届时一并改 zset_load）。
pub(crate) fn zset_cmp(a: &(f64, Vec<u8>), b: &(f64, Vec<u8>)) -> std::cmp::Ordering {
    a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1))
}

/// 排名下标归一（ZRANGE/ZREVRANGE/ZREMRANGEBYRANK/ZPOP* 共用）：
/// 负数 = len+n；越界钳到 [0, len]。返回半开区间 [start, stop_ex)
/// （空区间 = start >= stop_ex）。修复原三处手写归一的 usize 回绕 panic：
/// `(stop+1).min(len) as usize` 在 stop < -len-1 时为负值，as usize 回绕
/// usize::MAX → 切片/drain panic（ZRANGE z -5 -5、len=3 可达）。
pub(crate) fn normalize_rank_range(start: isize, stop: isize, len: usize) -> (usize, usize) {
    let len_i = len as isize;
    let s = if start < 0 { len_i + start } else { start };
    let s = s.clamp(0, len_i) as usize;
    let e = if stop < 0 { len_i + stop } else { stop } + 1;
    let e = e.clamp(0, len_i) as usize;
    (s, e.max(s))
}

// ---- 树操作（全部要求调用方已持 registry_shard(TAG_ZSET, key) 锁）----

/// 树 peek（只查不建）：命中返回 Arc 快照（不可变视图）；未建/门槛下 None。
/// 冷路径分派与读路径用——避免 get_or_build 的自动重建吞掉 pax 兜底分支。
pub(crate) fn zset_tree_peek(
    engine: &PksEngine,
    ns: &str,
    key: &[u8],
) -> Option<std::sync::Arc<ZsetTree>> {
    let idx = tree_shard_index(ns, key);
    let shard = TREE_SHARDS[idx].map.read();
    shard.get(&tree_ident(engine, ns, key)).cloned()
}

/// 建树（或取既有树）。过门槛（≥ZSET_TREE_MIN）且无树时重建。
/// 返回全序扁平表（O(N) 物化——暖机路径/测试用；热查询走 peek+块操作）。
pub(crate) fn zset_tree_get_or_build(
    engine: &PksEngine,
    ns: &str,
    key: &[u8],
    build: impl FnOnce() -> Vec<(f64, Vec<u8>)>,
) -> Option<Vec<(f64, Vec<u8>)>> {
    let idx = tree_shard_index(ns, key);
    let mut shard = TREE_SHARDS[idx].map.write();
    let ident = tree_ident(engine, ns, key);
    if let Some(tree) = shard.get(&ident) {
        return Some(tree.flatten());
    }
    let items = build();
    if items.len() < ZSET_TREE_MIN {
        return None; // 未过门槛：不建树，调用方走全量路径
    }
    // plan56 L2：建树同步物化 pax 表（冷路径兜底从此就绪；items 已全序）
    pax_zset_refresh(engine, ns, key, &items);
    shard.insert(ident, std::sync::Arc::new(ZsetTree::from_sorted_flat(items.clone())));
    Some(items)
}

/// 增量维护：删除 (old_score, member)。无树零动作。调用方持同键分片锁。
///
/// 写侧成本两态（同键分片锁内，同键写串行——快路径命中的前提）：
/// - **快路径**：树 RwLock 写锁内 `Arc::get_mut` 独占（无并发读者持有
///   快照）→ 原地单块二分删除（O(log C + log M) + ≤2×TREE_CHUNK_TARGET
///   元素位移，零分配）。
/// - 慢路径：有读者在途 → 深拷贝改完换新条目（O(N)，正确性优先）。
pub(crate) fn zset_tree_remove(
    engine: &PksEngine,
    ns: &str,
    key: &[u8],
    old: f64,
    member: &[u8],
) {
    let idx = tree_shard_index(ns, key);
    let ident = tree_ident(engine, ns, key);
    let mut shard = TREE_SHARDS[idx].map.write();
    let Some(tree) = shard.get_mut(&ident) else {
        return;
    };
    let target = (old, member.to_vec());
    // 快路径：条目独占 → 原地删
    if let Some(zt) = std::sync::Arc::get_mut(tree) {
        zt.remove_pair(&target);
        return;
    }
    // 慢路径：深拷贝 → 删 → 换新条目
    let mut cloned = ZsetTree::clone(tree);
    drop(shard);
    cloned.remove_pair(&target);
    TREE_SHARDS[idx].map.write().insert(ident, std::sync::Arc::new(cloned));
}

/// 增量维护·批量删除（树路径 ZREMRANGE*/ZPOP*）：K 个 (score, member)
/// 一次维护。与逐个 zset_tree_remove 的差异：慢路径深拷贝**一次**而非 K
/// 次（有读者持快照时逐删 = K×O(N) 整树拷贝——K 大时不可接受）。
/// 无树零动作。调用方持同键分片锁。
pub(crate) fn zset_tree_remove_batch(
    engine: &PksEngine,
    ns: &str,
    key: &[u8],
    victims: &[(f64, Vec<u8>)],
) {
    if victims.is_empty() {
        return;
    }
    let idx = tree_shard_index(ns, key);
    let ident = tree_ident(engine, ns, key);
    let mut shard = TREE_SHARDS[idx].map.write();
    let Some(tree) = shard.get_mut(&ident) else {
        return;
    };
    // 快路径：条目独占 → 原地逐删（每删 O(log C + log M)）
    if let Some(zt) = std::sync::Arc::get_mut(tree) {
        for v in victims {
            zt.remove_pair(v);
        }
        return;
    }
    // 慢路径：深拷贝一次 → K 删 → 换新条目
    let mut cloned = ZsetTree::clone(tree);
    drop(shard);
    for v in victims {
        cloned.remove_pair(v);
    }
    TREE_SHARDS[idx].map.write().insert(ident, std::sync::Arc::new(cloned));
}

/// 增量维护：score 更新 = 二分删旧 + 二分插新；新 member = 仅插入。
/// 无树零动作（未过门槛/已失效）。调用方持同键分片锁。
/// 写侧成本两态同 zset_tree_remove（快路径原地 / 慢路径深拷贝）。
pub(crate) fn zset_tree_upsert(
    engine: &PksEngine,
    ns: &str,
    key: &[u8],
    old: Option<f64>,
    new: f64,
    member: &[u8],
) {
    let idx = tree_shard_index(ns, key);
    let ident = tree_ident(engine, ns, key);
    let mut shard = TREE_SHARDS[idx].map.write();
    let Some(tree) = shard.get_mut(&ident) else {
        return;
    };
    // 快路径：条目独占 → 原地删插（零整树拷贝）
    if let Some(zt) = std::sync::Arc::get_mut(tree) {
        if let Some(old_score) = old {
            zt.remove_pair(&(old_score, member.to_vec()));
        }
        zt.insert_pair((new, member.to_vec()));
        return;
    }
    // 慢路径：深拷贝 → 改 → 换新条目
    let mut cloned = ZsetTree::clone(tree);
    drop(shard);
    if let Some(old_score) = old {
        cloned.remove_pair(&(old_score, member.to_vec()));
    }
    cloned.insert_pair((new, member.to_vec()));
    TREE_SHARDS[idx].map.write().insert(ident, std::sync::Arc::new(cloned));
}

/// 整树替换（zset_store 整写 / 缩到空）：有树则换内容，无树不建（门槛
/// 检查在 zset_tree_get_or_build 建树侧）。
pub(crate) fn zset_tree_replace(
    engine: &PksEngine,
    ns: &str,
    key: &[u8],
    items: &[(f64, Vec<u8>)],
) {
    let idx = tree_shard_index(ns, key);
    let mut shard = TREE_SHARDS[idx].map.write();
    let ident = tree_ident(engine, ns, key);
    if shard.get(&ident).is_some() {
        // 树内序不变式：调用方传的 items 是"读改写"中间态（改 score 后
        // 未重排——fuzz 实锤错位），入树前必须归位到 zset_cmp 全序，
        // 否则二分（upsert/range）与读侧序全部失效。
        let mut sorted = items.to_vec();
        sorted.sort_by(zset_cmp);
        shard.insert(ident, std::sync::Arc::new(ZsetTree::from_sorted_flat(sorted)));
    }
}

/// 生命周期失效（DEL/RENAME/TTL 过期/清键）：丢弃树。恒安全（无树 no-op）。
pub(crate) fn zset_tree_invalidate(engine: &PksEngine, ns: &str, key: &[u8]) {
    let idx = tree_shard_index(ns, key);
    TREE_SHARDS[idx].map.write().remove(&tree_ident(engine, ns, key));
    // plan56 L2：pax 物化表随树同生命周期失效（DEL/RENAME/TTL 过期级联）
    pax_zset_drop(engine, ns, key);
}


/// 基准探针（doc-hidden，非稳定 API）：只丢树（pax 保留）——模拟重启后
/// 树失/物化表在的冷路径形态，供 l2_cold_bench 用。
#[doc(hidden)]
pub fn zset_tree_drop_keep_pax_pub(engine: &PksEngine, ns: &str, key: &[u8]) {
    let idx = tree_shard_index(ns, key);
    TREE_SHARDS[idx].map.write().remove(&tree_ident(engine, ns, key));
}

/// 基准探针（doc-hidden）：树+pax 全失效（invalidate 的直通面）
#[doc(hidden)]
pub fn zset_tree_invalidate_pub(engine: &PksEngine, ns: &str, key: &[u8]) {
    zset_tree_invalidate(engine, ns, key);
}

// ============ plan56 L2：大 ZSet pax 物化表（冷层，与树缓存同族加速层） ===========
//
// 分层（热区+pax 原生模式应用到结构层，同 bitcask→PaxBackend 先例）：
// - L0 member key O(1) 点写（plan47 W3，不动）
// - L1 树缓存（P0）：热路径有序表，二分 + LIMIT 提前终止
// - L2 pax 物化表（本段）：**冷路径兜底**——树缺失（进程重启/冷键）时
//   的范围查询走 pax 列存 + zone map 剪枝，免付整树重建价（O(N log N)）。
//
// 正确性纪律（同 P0）：引擎双源恒权威，pax 表是可随时重建的加速层；
// 任何一致性疑点弃表回退 zset_load_view。表是**完整快照**（重建时全量
// 重写，不做增量刷新——写侧零新税，刷新只发生在整写收敛时机）。
//
// schema：seq(I64 主键，物化序) / score(F64) / member(String)。
// score 有序写入 → 块间单调 → zone map 剪枝有效（块内命中即整段连续，
// LIMIT 截断在消费侧做）。

