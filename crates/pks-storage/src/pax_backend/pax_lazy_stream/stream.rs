//! LazyChunkStream 主体（自 pax_lazy_stream.rs 1:1 下沉）。

//! plan37 优化：lazy 扫描的并行解码流。
//!
//! 旧 Streaming 路径把块迭代器包在 `Mutex` 里，`next()`（含解压 + 解码）
//! 在锁内执行——DataFusion 的 N 个分区并发取块时，解码实际被串行化：
//! SF=0.5 lineitem 29,297 块 × ~0.75ms/块 ≈ 22s/查询（Q1/Q6/Q10 全栽；
//! eager 同块转换仅 ~0.045ms/块，16-20 倍差实锤锁内解码）。
//!
//! 本模块以 `AtomicUsize` 游标 + 批量 rayon 并行解码替代：各分区每次
//! `fetch_add` 领取一个 batch（默认 8 块），batch 内块级并行解压+转换，
//! 解码墙钟 ÷ (分区数 × batch_size)。
//!
//! 余量缓冲（batch 解码产出 > 消费节奏的部分）存在**流自身**的
//! `Mutex<VecDeque>` 里——锁只护 push/pop（指针移动级临界区），解码在锁外
//! rayon 并行（与被证伪的"锁内解码"模型①不是一回事）。此前把余量放在
//! 线程 TLS 的方案有两个正确性漏洞（2026-08-28 归因，SF=3/SF=100 复现）：
//! ①消费方中途放弃后 TLS 残留旧流 chunks，同线程新流实例会 pop 到**别的表**
//! 的数据——列名全 miss → 全 null 列 → "non-nullable contains null" 批量炸；
//! ②即便加流身份 tag 门，tokio 同线程**两个活流**交错调度时（task 让出线程、
//! 另一 task 接管）tag 门会丢弃暂停流的余量，而游标已越过 → 静默丢块。
//! 归属在流自身则两种情形都不存在，死流随 Drop 自动回收。
//!
//! 语义与旧路径完全一致：同一 `LazyPaxSource::read_block`（key_range 剪枝）
//! 以及 `lazy_block_chunk`（delta 覆盖排除 + gather 转换器），差分测试
//! （tests/pax_lazy_tests.rs）锁定两路径产物逐列一致。

use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use rayon::prelude::*;

use crate::pax_backend::pax_table_scan::lazy_block_chunk;
use crate::pax_backend::utils::pax_lazy::LazyPaxSource;
use pks_common::entity::EntityDef;
use pks_common::error::{PksError, PksResult};
use pks_common::storage_backend::ColumnarChunk;
use pks_common::storage_backend::NullMask as NullMaskAlias;

/// 十八期：null 掩码行 gather（delta 尾块 key_range 行过滤用）
fn mask_gather(bits: &[bool], live: &[usize]) -> Vec<bool> {
    live.iter()
        .map(|&i| bits.get(i).copied().unwrap_or(true))
        .collect()
}

/// 批量解码窗口（fetch_add 一次独占领取的块数；批内 rayon 块级并行）。
const PARALLEL_BATCH: usize = 8;

/// 一张 lazy 表的并行块扫描流：块游标原子推进，批内 rayon 并行解码。
///
/// plan37.2 并发模型（两代实测的合题）：
/// - 旧旧版（fetch_add(8) + 共享 Mutex 缓冲）：单消费者快（批内 rayon），
///   但多消费者在 Mutex 上排队等整批解码，32 线程 3903ms 劣于单线程
///   3059ms——被探针证伪。
/// - 前版（fetch_add(1) 无锁领块）：多消费者不再劣化，但每块串行解码，
///   单消费者丢掉批级并行（3059→5609ms）。
/// - 现版：`fetch_add(PARALLEL_BATCH)` **独占**领取一个块区间（互不相交，
///   天然无锁），批内 rayon 块级并行，余量 chunk 存流自身 stash（见模块头
///   注释——TLS 方案已废弃，跨实例混流/交错丢块两缺陷）。
///
/// `keys_only`（COUNT(*) 等零投影专用）：projected_cols 出 `Some([])`，
/// read_pax_block_parallel 对全部列只读帧头 O(1) skip，块成本 ≈ 解析
/// 块头 + keys + deleted（行数钉在 keys 上，列数据消费方忽略）。
pub struct LazyChunkStream {
    src: Arc<LazyPaxSource>,
    block_cursor: AtomicUsize,
    key_range: Option<(i64, i64)>,
    /// 二十期：单点 key_range（主键等值 lo==hi）时的 bloom 剪枝键——
    /// 聚类表（按非主键列排序）块间主键乱序，key_range 区间剪枝失效退化
    /// 近全扫（SF=10 实测 l_pk 点查 0.05→9.97ms）；idx v3 bloom 不依赖
    /// 键序（每块独立概率结构，无假阴性），块级判定追加 contains。
    /// bloom 缺位（v1 idx）→ None 恒不剪，行为与旧版一致。
    bloom_key: Option<i64>,
    entity: EntityDef,
    fields: Vec<String>,
    delta_keys: Arc<HashSet<i64>>,
    /// delta 尾块（开库后写入的行）：顺序消费，与旧路径 `.chain(delta_tail)` 同语义
    tail: Vec<Mutex<Option<ColumnarChunk>>>,
    tail_cursor: AtomicUsize,
    /// 尾块行数合计（构造时快照——`next_tail` 会 take 走 chunk，统计口径需先留底）
    tail_rows: u64,
    table: String,
    /// plan37 ④a：投影列索引（构造时算一次）——`Some` = 只解这些列
    /// （read_block_projected 跳非投影压缩列）；`None` = 全列。表外列
    /// （fields 含非实体列）不出现在这里，由 lazy_block_chunk 产 Null 列。
    projected_cols: Option<Vec<usize>>,
    /// 批量解码余量（本流私有；锁只护队头/队尾操作，解码在锁外——见模块头）
    stash: Mutex<VecDeque<PksResult<ColumnarChunk>>>,
    /// BATCH-15 七期：列级 zone 剪枝 hints（列索引, RangeHint）——stable 块
    /// 解出后（zone map 在块内列上）与 hint 求交，交空整块跳过（省 chunk 物化
    /// 与下游 delta 排除）。构造时由 build_lazy_stream 从 RangeHint 表换算。
    col_hints: Vec<(usize, pks_common::storage_backend::RangeHint)>,
    /// C-2 存储层 JSON 键 GIN 探测（列索引, GinProbe）——stable 块解出后对
    /// 探测列按需建 posting（gin 不在盘上，随列数据确定性重建），探测得候选
    /// PK 集做行级掩码（必要条件剪枝，FilterExec 兜底终判）。构造时解析列
    /// 索引（投影外列未解出 → 丢弃该探测，保守多扫）。
    gin_probes: Vec<(usize, pks_common::storage_backend::GinProbe)>,
}

impl LazyChunkStream {
    #[allow(clippy::too_many_arguments)]
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        src: Arc<LazyPaxSource>,
        key_range: Option<(i64, i64)>,
        entity: EntityDef,
        fields: Vec<String>,
        delta_keys: HashSet<i64>,
        tail: Vec<ColumnarChunk>,
        table: String,
        keys_only: bool,
        col_hints: Vec<(usize, pks_common::storage_backend::RangeHint)>,
        gin_probes: Vec<pks_common::storage_backend::GinProbe>,
    ) -> Self {
        let tail_rows = tail.iter().map(|c| c.num_rows() as u64).sum();
        // 投影列索引：fields 空 = 全列；否则映射到实体字段位置（表外列滤除，
        // lazy_block_chunk 会为它们产 Null 列）。与 lazy_block_chunk 的 col_indices
        // 口径一致：实体字段序 = 盘上列序（系统列 _pks_uid/_pks_owner 追加在尾，
        // 投影不可能引用）。
        //
        // keys_only 覆盖（零投影语义）：Some([]) 让 read_pax_block_parallel
        // 对全部列只读帧头 O(1) skip——COUNT(*) 不再为拿行数解压整表。
        let projected_cols = if fields.is_empty() {
            if keys_only { Some(Vec::new()) } else { None }
        } else {
            Some(
                fields
                    .iter()
                    .filter_map(|f| entity.fields.iter().position(|ef| ef.name == *f))
                    .collect(),
            )
        };
        // 二十期：单点窗（等值）且 bloom 在，才启用（构造期一次判定，
        // 先判后移——src 随后 move 进结构体）
        let bloom_key = match key_range {
            Some((lo, hi)) if lo == hi && src.bloom_available() => Some(lo),
            _ => None,
        };
        // C-2：GIN 探测列索引解析。keys_only（0 列跳帧）无列数据可建 posting
        // → 全丢；投影模式（projected_cols = Some）下探测列不在投影集 → 该列
        // 未解出 → 丢弃该探测（保守多扫，FilterExec 兜底）；全列（None）全留。
        let gin_probes_resolved: Vec<(usize, pks_common::storage_backend::GinProbe)> =
            if keys_only {
                Vec::new()
            } else {
                gin_probes
                    .into_iter()
                    .filter_map(|p| {
                        let idx = entity.fields.iter().position(|f| f.name == p.column)?;
                        if let Some(proj) = &projected_cols
                            && !proj.contains(&idx)
                        {
                            return None;
                        }
                        Some((idx, p))
                    })
                    .collect()
            };
        Self {
            src,
            block_cursor: AtomicUsize::new(0),
            bloom_key,
            key_range,
            entity,
            fields,
            delta_keys: Arc::new(delta_keys),
            tail: tail.into_iter().map(|c| Mutex::new(Some(c))).collect(),
            tail_cursor: AtomicUsize::new(0),
            tail_rows,
            table,
            projected_cols,
            stash: Mutex::new(VecDeque::with_capacity(PARALLEL_BATCH)),
            col_hints,
            gin_probes: gin_probes_resolved,
        }
    }

    /// stable 块数（不含 delta 尾块）——分区规划口径与旧路径一致
    pub fn total_blocks(&self) -> usize {
        self.src.num_blocks()
    }

    /// 分区数 = 块数 + 尾块数（并行度上限，与旧路径同口径）
    pub fn partitions(&self) -> usize {
        self.total_blocks() + self.tail.len()
    }

    /// CBO 统计口径行数：key_range 交叠块的行数和 + 尾块行数（快照）。
    ///
    /// O(块数) 只读 .pax.idx 内存元数据（`block_meta`，免解压）。delta 行级
    /// 排除与交叠块内剪枝会让实际产出更少——这是保守上界，量级正确即可
    /// （用途是 Join 顺序/构建侧等代价决策）。P1：修物理层统计报 Exact(0)
    /// 误导 CBO 的问题（provider 层 `statistics()` 已另报精确 count）。
    pub fn estimated_rows(&self) -> u64 {
        let (lo, hi) = match self.key_range {
            Some((lo, hi)) => (lo, hi),
            None => (i64::MIN, i64::MAX),
        };
        let mut rows = 0u64;
        for i in 0..self.src.num_blocks() {
            if let Some((_, rc, kmin, kmax)) = self.src.block_meta(i)
                && kmax >= lo
                && kmin <= hi
            {
                rows += rc as u64;
            }
        }
        rows + self.tail_rows
    }

    /// delta 层是否为空（无 WAL replay/开库后写入覆盖 stable 键）。
    ///
    /// plan44 W1：idx 统计是物化期快照，delta 非空时实际 null/distinct 与
    /// 快照有偏差 → 统计上报须降 Inexact；delta 空时快照即真值可报 Exact。
    pub fn delta_free(&self) -> bool {
        self.delta_keys.is_empty() && self.tail_rows == 0
    }

    /// idx v2 列统计（plan44 W1）：返回每实体字段位的 `(null_count, distinct_sum)`
    /// 聚合，含 delta 尾块行级合并（尾块量级 = delta 行数，小，逐列线性无妨）。
    ///
    /// - 按实体字段位索引（与盘上列序一致），表外列不在内；
    /// - idx 无统计节（v1）→ None（调用方统计 Absent，不谎报）；
    /// - delta 非空时 null_count 是保守上界（被覆盖 stable 行的 null 已计入
    ///   idx 快照），调用方配合 [`Self::delta_free`] 决定 Exact/Inexact。
    ///
    /// **正确性前提**：本流的 key_range 剪枝意味着"全表统计"只在
    /// key_range=None（无主键 hint）时成立——有 hint 的流返回的是全表口径
    /// （供 partition_statistics 全表统计用），与实际产出（交叠块子集）不同。
    /// 消费方（CBO 统计）按全表口径消费是既有语义（num_rows 同口径）。
    pub fn column_null_distinct_counts(&self) -> Option<(Vec<u64>, Vec<u64>)> {
        let stats = self.src.idx_column_stats()?;
        let n = self.entity.fields.len();
        let mut nulls = Vec::with_capacity(n);
        let mut distincts = Vec::with_capacity(n);
        for (_i, s) in stats.iter().enumerate().take(n) {
            nulls.push(s.null_count);
            distincts.push(s.distinct_sum);
        }
        // delta 尾块合并：尾块列按 field_names 对齐实体字段位累加
        for m in &self.tail {
            let Ok(guard) = m.lock() else { continue };
            let Some(c) = guard.as_ref() else { continue };
            for (fi, f) in self.entity.fields.iter().enumerate() {
                if let Some(ci) = c.field_names.iter().position(|n| n == &f.name) {
                    nulls[fi] += c.columns.get(ci).map(|col| col.null_count()).unwrap_or(0) as u64;
                    // delta 行的 distinct 贡献无法廉价精确合并（需与全表去重），
                    // 保持 idx 快照值——跨块求和本就是上界（Inexact 口径）
                }
            }
        }
        Some((nulls, distincts))
    }

    /// 无锁取下一个 chunk：先吃本线程 TLS 余量；空则 `fetch_add(PARALLEL_BATCH)`
    /// **独占**领取一个块区间，批内 rayon 块级并行解码（plan37.2 模型，见类型
    /// 文档——段互不相交零锁，余量留在本线程零共享）。
    pub fn next_chunk(&self) -> Option<PksResult<ColumnarChunk>> {
        // 十八期修复（点查探针挖出的公共 bug）：整批被剪枝（key_range/zone/
        // delta 全覆盖）时 stash 为空——原实现直接返回 None，消费方视为流
        // 终止，**后续块永远不产出**（SF=10 实测 l_pk∈[12340,12350]：首批
        // 8 块全剪 → 0 行，而命中块在第 12 块）。改为循环领批直到产出或耗尽。
        loop {
            // 余量直取（流私有 stash；锁只护 pop，无解码）
            if let Some(item) = self.stash.lock().ok().and_then(|mut q| q.pop_front()) {
                return Some(item);
            }

            // 独占领取一个块区间
            let start = self
                .block_cursor
                .fetch_add(PARALLEL_BATCH, Ordering::Relaxed);
            if start >= self.src.num_blocks() {
                return self.next_tail();
            }
            let end = (start + PARALLEL_BATCH).min(self.src.num_blocks());
            self.fill_batch_stash(start, end);
            // 空批（全剪）时回到循环头继续领下一批
        }
    }

    /// 批区间 → 批内 rayon 块级并行解码，产出按序写入流自身 stash。
    fn fill_batch_stash(&self, start: usize, end: usize) {
        let entity = &self.entity;
        let fields = &self.fields;
        let delta_keys = &self.delta_keys;
        let table = &self.table;
        let key_range = self.key_range;
        let projected = self.projected_cols.as_deref();

        let col_hints = &self.col_hints;
        let bloom_key = self.bloom_key;
        let results: Vec<PksResult<ColumnarChunk>> = (start..end)
            .into_par_iter()
            .map(|i| {
                // 二十期：单点 key_range 的 bloom 剪枝（解块前，O(bit)）。
                // 聚类表主键乱序使 key_range 区间剪枝失效，bloom 以概率
                // 结构补位（无假阴性）；假阳性块照旧解块，扫描层兜底。
                if let Some(key) = bloom_key
                    && !self.src.bloom_may_contain(i, key)
                {
                    return Ok(None);
                }
                match self.src.read_block_projected(i, key_range, projected) {
                    Ok(None) => Ok(None), // 剪枝跳过
                    Ok(Some(block)) => {
                        let mut block = block;
                        // BATCH-15 八期：delta 空短路——delta_keys.is_empty() 时
                        // all() 恒 false（空集无元素可覆盖），逐 key HashSet 查询
                        // （块 keys 数量级 8192）整体跳过。只读查询 delta 恒空。
                        if !delta_keys.is_empty()
                            && block.keys.iter().all(|k| delta_keys.contains(k))
                        {
                            return Ok(None); // delta 全覆盖，整块跳过
                        }
                        // BATCH-15 七期：列级 zone 剪枝（解块后、物化前）。hint 列
                        // 必须在投影集内 zone map 才被解出（v5 跳帧不解非投影列），
                        // provider 侧保证：fields 含谓词列（DF 语义 FilterExec 引用
                        // 投影列），build_lazy_stream 的 fields==out_fields 同源。
                        // 无 hint 块照旧；判交空记 skipped 计数器（与 eager 口径齐）。
                        if !col_hints.is_empty() {
                            super::super::utils::zone_map_record_check();
                            let pruned = col_hints.iter().any(|(ci, h)| {
                                block
                                    .columns
                                    .get(*ci)
                                    .and_then(|c| c.zone_map.as_ref())
                                    .is_some_and(|zm| {
                                        !super::super::utils::zone_overlaps_hint(zm, h)
                                    })
                            });
                            if pruned {
                                super::super::utils::zone_map_record_skip();
                                return Ok(None);
                            }
                        }
                        // C-2 存储层 JSON 键 GIN 剪枝（解块后、物化前）：对探测列
                        // 按需建 posting（盘上无索引，随列数据确定性重建），探测得
                        // 候选 PK 集。候选集是**必要条件**掩码——不在集合的行对谓词
                        // 必假可剪，在集合的行由 FilterExec 兜底终判。任一探测列未
                        // 解出（投影外）→ 放弃本块剪枝（保守多扫）。
                        let mut gin_keep: Option<std::collections::HashSet<i64>> = None;
                        if !self.gin_probes.is_empty() {
                            let mut abandon = false;
                            for (ci, probe) in &self.gin_probes {
                                let set = match block.columns.get_mut(*ci) {
                                    Some(col) => {
                                        if col.gin.is_none() {
                                            col.compute_gin(&block.keys);
                                        }
                                        col.gin
                                            .as_ref()
                                            .and_then(|g| g.candidate_set(&probe.keys, probe.all))
                                    }
                                    None => {
                                        abandon = true;
                                        break;
                                    }
                                };
                                // 合取合并（多探测 = AND；单探测 None = 无约束）
                                gin_keep = match (gin_keep, set) {
                                    (None, s) => s,
                                    (Some(mut acc), Some(s)) => {
                                        acc.retain(|pk| s.contains(pk));
                                        Some(acc)
                                    }
                                    (acc, None) => acc,
                                };
                                if gin_keep.as_ref().is_some_and(|s| s.is_empty()) {
                                    return Ok(None); // 零候选，整块跳过
                                }
                            }
                            if abandon {
                                gin_keep = None;
                            }
                            // C-2 候选率仪表：stable 块按**行**计量——进入
                            // 判定的块行数 vs 被剪掉的行数。放弃剪枝的块记
                            // 候选 = 剪掉 = 0（剪枝率口径里不计未剪的块）。
                            if let Some(set) = gin_keep.as_ref() {
                                let cand = block.keys.len() as u64;
                                crate::pax_backend::utils::gin_prune_record(
                                    cand,
                                    cand.saturating_sub(set.len() as u64),
                                );
                            }
                        }
                        if projected == Some(&[] as &[usize]) {
                            // keys_only：0 列 chunk，行数由 keys 携带（delta 行级排除照常）
                            Ok(Some(ColumnarChunk {
                                keys: block
                                    .keys
                                    .iter()
                                    .filter(|k| !delta_keys.contains(k))
                                    .copied()
                                    .collect(),
                                columns: Vec::new(),
                                field_names: Vec::new(),
                            }))
                        } else {
                            let chunk = lazy_block_chunk(
                                &block,
                                entity,
                                fields,
                                delta_keys,
                                gin_keep.as_ref(),
                            );
                            Ok(Some(chunk))
                        }
                    }
                    Err(e) => Err(PksError::IoContext {
                        context: format!("lazy block read failed (table {table})"),
                        source: e,
                    }),
                }
            })
            .filter_map(|r| match r {
                Ok(Some(chunk)) => Some(Ok(chunk)),
                Ok(None) => None, // 剪枝/全覆盖跳过
                Err(e) => Some(Err(e)),
            })
            .collect();

        // 写回流私有 stash（锁只护 extend，队列随流 Drop 回收——无跨实例残留）
        if let Ok(mut q) = self.stash.lock() {
            q.extend(results);
        }
    }

    fn next_tail(&self) -> Option<PksResult<ColumnarChunk>> {
        let t = self.tail_cursor.fetch_add(1, Ordering::Relaxed);
        let slot = self.tail.get(t)?;
        let chunk = {
            let mut g = match slot.lock() {
                Ok(g) => g,
                Err(_) => {
                    return Some(Err(PksError::Internal(pks_common::i18n::msg("lazy delta tail-block lock poisoned", &[]))));
                }
            };
            g.take()?
        };
        // 十八期修复（r22 契约 + 点查探针挖出）：delta 尾行补 key_range
        // 行级过滤——尾块不参与块级剪枝（无 zone map），但行过滤语义与
        // stable 块一致（窗外行不产出）。
        //
        // C-2 深化：尾行补 GIN 行级必要条件剪枝（stable 块走 posting 候选集，
        // 尾块是 Compact 逐值载体无 posting → 走 gin_row_may_match 逐行判定，
        // 与块级 candidate_set 语义逐字一致：all=全含 / any=任含 / 无法判定保留）。
        // 两级过滤（key_range 行窗 + GIN 行级）合成同一 keep 索引集，只重组一次。
        let keep_rows = tail_keep_rows(
            &chunk,
            self.projected_cols.as_deref(),
            &self.gin_probes,
            self.key_range,
        );
        let keep_all: Vec<usize> = match keep_rows {
            Some(k) if k.is_empty() => return self.next_tail(), // 全被剪空 → 下一尾块
            Some(k) if k.len() == chunk.keys.len() => return Some(Ok(chunk)), // 无一行被剪
            Some(k) => k,
            None => return Some(Ok(chunk)), // 无过滤条件 → 零拷贝直返
        };
        Some(Ok(pks_common::storage_backend::ColumnarChunk {
            keys: keep_all.iter().map(|&i| chunk.keys[i]).collect(),
            columns: chunk
                .columns
                .iter()
                .map(|c| {
                    use pks_common::storage_backend::ChunkColumn;
                    match c {
                        ChunkColumn::I64 { values, nulls } => ChunkColumn::I64 {
                            values: keep_all.iter().map(|&i| values[i]).collect(),
                            nulls: NullMaskAlias::new(mask_gather(nulls.bits(), &keep_all)),
                        },
                        ChunkColumn::SharedI64 { values, nulls } => {
                            ChunkColumn::SharedI64 {
                                values: std::sync::Arc::new(
                                    keep_all.iter().map(|&i| values[i]).collect(),
                                ),
                                nulls: std::sync::Arc::new(NullMaskAlias::new(mask_gather(
                                    nulls.bits(),
                                    &keep_all,
                                ))),
                            }
                        }
                        _ => {
                            // 其他变体逐值 Compact 重组（尾块行数 =
                            // delta 行数，量级小，无热路径顾虑）
                            let mut out = Vec::with_capacity(keep_all.len());
                            for &i in &keep_all {
                                out.push(c.get_compact(i));
                            }
                            ChunkColumn::Compact(out)
                        }
                    }
                })
                .collect(),
            field_names: chunk.field_names.clone(),
        }))
    }
}

/// delta 尾块行级过滤：key_range 行窗 + GIN 行级必要条件，返回保留行下标。
///
/// 返回 `None` = 无任何过滤条件（调用方零拷贝直返）；`Some(vec![])` = 全被剪空。
///
/// `projected_cols`：`Some(proj)` 时探测列的**实体列序**需映射到 chunk 列序
/// （投影子集）；`None`（全列）时恒等映射。映射不到的探测在构造期已被丢弃，
/// 此处再兜一层 `true`（保留行，方向安全：多查不少查）。
///
/// GIN 语义与块级 `GinPosting::candidate_set` 逐字一致：`all=true` 全含（`?&`/`@>`），
/// `all=false` 任含（`?|`）；`gin_row_may_match` 对无法判定的值恒返回 `true`。
fn tail_keep_rows(
    chunk: &pks_common::storage_backend::ColumnarChunk,
    projected_cols: Option<&[usize]>,
    gin_probes: &[(usize, pks_common::storage_backend::GinProbe)],
    key_range: Option<(i64, i64)>,
) -> Option<Vec<usize>> {
    use pks_common::storage_backend::{ChunkColumn, gin_row_may_match};
    let probes: Vec<(usize, &pks_common::storage_backend::GinProbe)> = gin_probes
        .iter()
        .filter_map(|(ci, probe)| {
            let pos = match projected_cols {
                Some(proj) => proj.iter().position(|p| *p == *ci)?,
                None => *ci,
            };
            Some((pos, probe))
        })
        .collect();
    if key_range.is_none() && probes.is_empty() {
        return None;
    }
    // 候选率仪表：只计 GIN 必要条件这一类剪枝，key_range 行窗剪枝不混入
    // （两类剪枝口径互不污染）。gin_kept 单独数——只统计过了 GIN 判定的行，
    // 避免与 key_range 剪掉的行混算。
    let mut gin_kept = 0u64;
    let keep: Vec<usize> = (0..chunk.keys.len())
        .filter(|i| {
            let i = *i;
            if let Some((lo, hi)) = key_range
                && !(lo..=hi).contains(&chunk.keys[i])
            {
                return false;
            }
            // 无 GIN 探测 = 无 GIN 约束 → 放行（只受 key_range 行窗约束）
            let gin_ok = probes.is_empty()
                || probes.iter().all(|(pos, probe)| match chunk.columns.get(*pos) {
                    Some(c) => gin_row_may_match(&c.get_compact(i), &probe.keys, probe.all),
                    None => true,
                });
            if gin_ok {
                gin_kept += 1;
            }
            gin_ok
        })
        .collect();
    if !probes.is_empty() {
        let cand = chunk.keys.len() as u64;
        crate::pax_backend::utils::gin_prune_record(cand, cand.saturating_sub(gin_kept));
    }
    Some(keep)
}

/// 旧 `scan_columns_iter` 接口的适配器（串行消费同一流，解码逻辑单份）。
pub(crate) struct LazyChunkIter(pub(crate) Arc<LazyChunkStream>);
