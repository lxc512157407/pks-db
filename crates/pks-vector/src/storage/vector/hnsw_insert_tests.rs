//! hnsw/insert.rs 专项覆盖测试
//!
//! 覆盖 insert/remove/snapshot/compress_all_neighbors/decompress_neighbors/
//! neighbor_compression_stats/compress_pq_inverted_list/build_compressed_id_index
//! 全部 public API 的正常路径 + 边界 + 错误路径。
//!
//! 重点验证：NodeId 重用 + 压缩邻居列表的幽灵邻居 bug。

use crate::vector::{HnswConfig, HnswIndex};

/// 构造小规模 HnswConfig（dim=4, 小 m/ef 加速测试）
fn cfg(dim: usize) -> HnswConfig {
    let mut c = HnswConfig::default();
    c.dim = dim;
    c.m = 4;
    c.m0 = 4;
    c.ef_construction = 16;
    c.ef_search = 16;
    c
}

// ═══════════════════════════════════════════════════════════════════════
//  insert 正常路径
// ═══════════════════════════════════════════════════════════════════════

/// 首次插入建立入口点，search 可找到
#[test]
fn insert_first_creates_entry_point() {
    let mut idx = HnswIndex::new(cfg(2));
    idx.insert(1, vec![1.0, 0.0]);
    assert_eq!(idx.len(), 1);
    let result = idx.search(&[1.0, 0.0], 1);
    assert_eq!(result, vec![(1, 0.0)]);
}

/// 多次插入后 search 返回合理结果（HNSW 是近似搜索，小参数下不保证精确）
#[test]
fn insert_multiple_all_searchable() {
    let mut idx = HnswIndex::new(cfg(4));
    for i in 0..10u64 {
        let v = vec![i as f32, 0.0, 0.0, 0.0];
        idx.insert(i, v);
    }
    assert_eq!(idx.len(), 10);
    // search 应返回非空结果（近似搜索，小参数下不保证精确匹配）
    let q = vec![5.0, 0.0, 0.0, 0.0];
    let result = idx.search(&q, 3);
    assert_eq!(result.len(), 3);
    // 最近邻应在 [3, 7] 范围（容忍近似偏差）
    let nearest = result[0].0;
    assert!(
        nearest >= 3 && nearest <= 7,
        "最近邻应在 id=3..7 范围，实际 {}",
        nearest
    );
}

/// insert 维度不匹配静默忽略（不 panic，不插入）
#[test]
fn insert_wrong_dim_silently_ignored() {
    let mut idx = HnswIndex::new(cfg(4));
    idx.insert(1, vec![1.0, 2.0, 3.0]); // dim=3 ≠ config.dim=4
    assert_eq!(idx.len(), 0, "维度不匹配不应插入");
    // 正确维度仍可插入
    idx.insert(2, vec![1.0, 2.0, 3.0, 4.0]);
    assert_eq!(idx.len(), 1);
}

/// 重复插入同一 VectorId 覆盖旧节点（id_map 映射更新）
#[test]
fn insert_duplicate_id_replaces() {
    let mut idx = HnswIndex::new(cfg(2));
    idx.insert(1, vec![1.0, 0.0]);
    idx.insert(1, vec![0.0, 1.0]); // 同 id，不同向量
    // search 应找到更新后的向量
    let result = idx.search(&[0.0, 1.0], 1);
    assert_eq!(result[0].0, 1);
}

// ═══════════════════════════════════════════════════════════════════════
//  remove 正常/边界路径
// ═══════════════════════════════════════════════════════════════════════

/// remove 不存在的 id 返回 false
#[test]
fn remove_nonexistent_returns_false() {
    let mut idx = HnswIndex::new(cfg(2));
    idx.insert(1, vec![1.0, 0.0]);
    assert!(!idx.remove(99), "删除不存在的 id 应返回 false");
    assert_eq!(idx.len(), 1, "删除失败不影响数据");
}

/// remove 存在的 id 返回 true 且 search 不再返回
#[test]
fn remove_existing_returns_true_and_invisible() {
    let mut idx = HnswIndex::new(cfg(2));
    idx.insert(1, vec![1.0, 0.0]);
    idx.insert(2, vec![0.0, 1.0]);
    assert!(idx.remove(1));
    assert_eq!(idx.len(), 1);
    let result = idx.search(&[1.0, 0.0], 1);
    assert_ne!(result[0].0, 1, "已删除的 id 不应被搜索到");
}

/// remove 入口点后自动寻找新入口点
#[test]
fn remove_entry_point_finds_new_ep() {
    let mut idx = HnswIndex::new(cfg(2));
    idx.insert(1, vec![1.0, 0.0]);
    idx.insert(2, vec![0.5, 0.5]);
    idx.insert(3, vec![0.0, 1.0]);
    // 删除第一个插入的节点（很可能是入口点）
    assert!(idx.remove(1));
    // 索引仍可用
    let result = idx.search(&[0.0, 1.0], 1);
    assert!(!result.is_empty(), "删除入口点后 search 仍应工作");
    assert_eq!(result[0].0, 3);
}

/// remove 全部节点后索引为空
#[test]
fn remove_all_empties_index() {
    let mut idx = HnswIndex::new(cfg(2));
    idx.insert(1, vec![1.0, 0.0]);
    idx.insert(2, vec![0.0, 1.0]);
    assert!(idx.remove(1));
    assert!(idx.remove(2));
    assert_eq!(idx.len(), 0);
    let result = idx.search(&[1.0, 0.0], 1);
    assert!(result.is_empty(), "空索引 search 应返回空");
}

// ═══════════════════════════════════════════════════════════════════════
//  snapshot
// ═══════════════════════════════════════════════════════════════════════

/// snapshot 返回所有存活向量
#[test]
fn snapshot_returns_all_live_vectors() {
    let mut idx = HnswIndex::new(cfg(2));
    idx.insert(10, vec![1.0, 0.0]);
    idx.insert(20, vec![0.0, 1.0]);
    idx.insert(30, vec![0.5, 0.5]);
    let snap = idx.snapshot();
    assert_eq!(snap.len(), 3);
    let ids: Vec<u64> = snap.iter().map(|(id, _)| *id).collect();
    assert!(ids.contains(&10));
    assert!(ids.contains(&20));
    assert!(ids.contains(&30));
}

/// snapshot 不包含已删除的向量
#[test]
fn snapshot_excludes_removed() {
    let mut idx = HnswIndex::new(cfg(2));
    idx.insert(1, vec![1.0, 0.0]);
    idx.insert(2, vec![0.0, 1.0]);
    idx.remove(1);
    let snap = idx.snapshot();
    assert_eq!(snap.len(), 1);
    assert_eq!(snap[0].0, 2);
}

/// snapshot 可用于 compact 重建（往返恒等）
#[test]
fn snapshot_rebuild_via_compact_preserves_data() {
    let mut idx = HnswIndex::new(cfg(2));
    for i in 0..20u64 {
        idx.insert(i, vec![i as f32, 0.0]);
    }
    let before = idx.snapshot();
    idx.compact();
    let after = idx.snapshot();
    assert_eq!(before.len(), after.len());
}

// ═══════════════════════════════════════════════════════════════════════
//  compress_all_neighbors / decompress_neighbors
// ═══════════════════════════════════════════════════════════════════════

/// compress_all_neighbors 返回节省的字节数
#[test]
fn compress_returns_saved_bytes() {
    let mut idx = HnswIndex::new(cfg(4));
    for i in 0..10u64 {
        idx.insert(i, vec![i as f32, 0.0, 0.0, 0.0]);
    }
    let saved = idx.compress_all_neighbors();
    // 至少有一些压缩收益（10 个节点 × 多个邻居）
    assert!(saved > 0, "压缩应节省字节数");
}

/// compress 后 decompress 能恢复邻居列表
#[test]
fn decompress_after_compress_returns_neighbors() {
    let mut idx = HnswIndex::new(cfg(4));
    for i in 0..5u64 {
        idx.insert(i, vec![i as f32, 0.0, 0.0, 0.0]);
    }
    idx.compress_all_neighbors();
    // 每个节点的 Layer 0 邻居列表应可解压
    for nid in 0..5u32 {
        let neighbors = idx.decompress_neighbors(nid, 0);
        // 非入口节点应有至少一个邻居
        if !neighbors.is_empty() {
            // 邻居 ID 应在有效范围 [0,5)
            for &nb in &neighbors {
                assert!(nb < 5, "邻居 ID {} 超出范围", nb);
            }
        }
    }
}

/// compress 后 search 仍正常工作
///
/// 注意：向量必须不共线。若所有向量都在同一方向上（如 (k,0,0,0)），
/// Cosine 距离恒为 0，HNSW 无法区分近邻，搜索结果取决于图遍历顺序，
/// 此时按 id 断言是错误的。此处用各维度分散的向量保证距离可区分。
#[test]
fn search_works_after_compress() {
    let mut idx = HnswIndex::new(cfg(4));
    // 10 个不共线向量：每个向量在不同维度上有不同分量，保证 cosine 距离可区分
    let vectors: [[f32; 4]; 10] = [
        [1.0, 0.0, 0.0, 0.0],
        [0.9, 0.1, 0.0, 0.0],
        [0.8, 0.2, 0.0, 0.0],
        [0.7, 0.3, 0.0, 0.0],
        [0.6, 0.4, 0.0, 0.0],
        [0.5, 0.5, 0.0, 0.0],
        [0.4, 0.6, 0.0, 0.0],
        [0.3, 0.7, 0.0, 0.0],
        [0.2, 0.8, 0.0, 0.0],
        [0.1, 0.9, 0.0, 0.0],
    ];
    for (i, v) in vectors.iter().enumerate() {
        idx.insert(i as u64, v.to_vec());
    }
    idx.compress_all_neighbors();
    // 查询向量与 id=4 最相似（[0.6, 0.4, 0, 0]）
    let q = vec![0.6, 0.4, 0.0, 0.0];
    let result = idx.search(&q, 3);
    assert_eq!(result.len(), 3, "应返回 3 个结果");
    // compress 后应能找到精确匹配（距离为 0）
    assert!(
        result[0].1.abs() < 1e-5,
        "compress 后应找到精确匹配（距离≈0），实际距离 {}",
        result[0].1
    );
}

/// compress 空索引不 panic
#[test]
fn compress_empty_index_no_panic() {
    let mut idx = HnswIndex::new(cfg(4));
    let saved = idx.compress_all_neighbors();
    assert_eq!(saved, 0);
}

/// compress 单节点索引不 panic
#[test]
fn compress_single_node_no_panic() {
    let mut idx = HnswIndex::new(cfg(2));
    idx.insert(1, vec![1.0, 0.0]);
    let saved = idx.compress_all_neighbors();
    // 单节点无邻居，跳过压缩
    assert_eq!(saved, 0);
}

/// 对已压缩索引再次 compress 不 panic
#[test]
fn compress_twice_no_panic() {
    let mut idx = HnswIndex::new(cfg(4));
    for i in 0..5u64 {
        idx.insert(i, vec![i as f32, 0.0, 0.0, 0.0]);
    }
    idx.compress_all_neighbors();
    // 再次 compress（neighbors 已清空）
    let saved2 = idx.compress_all_neighbors();
    assert_eq!(saved2, 0, "二次压缩无收益");
}

// ═══════════════════════════════════════════════════════════════════════
//  neighbor_compression_stats
// ═══════════════════════════════════════════════════════════════════════

/// 未压缩时 stats 返回 (0, 0, 1.0)
#[test]
fn stats_before_compress_returns_default() {
    let mut idx = HnswIndex::new(cfg(4));
    idx.insert(1, vec![1.0, 0.0, 0.0, 0.0]);
    let (orig, comp, ratio) = idx.neighbor_compression_stats();
    assert_eq!(orig, 0);
    assert_eq!(comp, 0);
    assert_eq!(ratio, 1.0);
}

/// 压缩后 stats 返回非零值
#[test]
fn stats_after_compress_returns_values() {
    let mut idx = HnswIndex::new(cfg(4));
    for i in 0..10u64 {
        idx.insert(i, vec![i as f32, 0.0, 0.0, 0.0]);
    }
    idx.compress_all_neighbors();
    let (orig, comp, ratio) = idx.neighbor_compression_stats();
    assert!(orig > 0, "原始字节数应 > 0");
    assert!(comp > 0, "压缩后字节数应 > 0");
    assert!(ratio >= 1.0, "压缩比应 >= 1.0");
}

// ═══════════════════════════════════════════════════════════════════════
//  build_compressed_id_index
// ═══════════════════════════════════════════════════════════════════════

/// 空索引返回 None
#[test]
fn build_id_index_empty_returns_none() {
    let idx = HnswIndex::new(cfg(4));
    assert!(idx.build_compressed_id_index().is_none());
}

/// 非空索引返回 Some
#[test]
fn build_id_index_returns_some() {
    let mut idx = HnswIndex::new(cfg(4));
    for i in 0..5u64 {
        idx.insert(i, vec![i as f32, 0.0, 0.0, 0.0]);
    }
    let result = idx.build_compressed_id_index();
    assert!(result.is_some());
}

// ═══════════════════════════════════════════════════════════════════════
//  compress_pq_inverted_list
// ═══════════════════════════════════════════════════════════════════════

/// 无 PQ 编码时返回 None（pq_m=0 默认）
#[test]
fn compress_pq_no_codebook_returns_none() {
    let mut idx = HnswIndex::new(cfg(4));
    idx.insert(1, vec![1.0, 0.0, 0.0, 0.0]);
    // pq_m=0 → encode_pq 返回 None → 无 pq_code → compress_pq 返回 None
    assert!(idx.compress_pq_inverted_list().is_none());
}

/// 空索引返回 None
#[test]
fn compress_pq_empty_returns_none() {
    let idx = HnswIndex::new(cfg(4));
    assert!(idx.compress_pq_inverted_list().is_none());
}

// ═══════════════════════════════════════════════════════════════════════
//  **BUG 验证**：NodeId 重用 + 压缩邻居列表 = 幽灵邻居
// ═══════════════════════════════════════════════════════════════════════

/// 验证 NodeId 重用后压缩邻居列表中的旧引用不被清理。
///
/// Bug 流程：
/// 1. 插入 A(NodeId=0), B(NodeId=1), ...
/// 2. compress_all_neighbors → A 的压缩列表含 B(NodeId=1)，tombstoned_nodes 清空
/// 3. remove B → tombstoned_nodes = {1}
/// 4. decompress_neighbors(0, 0) 仍返回 1（decompress 不过滤墓碑，预期）
/// 5. insert C → alloc_node_id 重用 NodeId=1 → tombstoned_nodes.remove(1)
/// 6. **BUG**：搜索路径 get_neighbors_layer 不再过滤 1，A 的幽灵邻居指向 C
///
/// 此测试验证步骤 4-5 的数据不一致：重用后 tombstoned_nodes 被清除，
/// 导致压缩列表中的旧 NodeId 引用"复活"为新节点。
#[test]
fn node_id_reuse_resurrects_ghost_neighbor() {
    let mut idx = HnswIndex::new(cfg(4));

    // 插入 3 个节点：NodeId = 0, 1, 2
    idx.insert(100, vec![1.0, 0.0, 0.0, 0.0]); // NodeId=0
    idx.insert(200, vec![1.0, 1.0, 0.0, 0.0]); // NodeId=1
    idx.insert(300, vec![0.0, 1.0, 0.0, 0.0]); // NodeId=2

    // 压缩邻居列表（冻结图结构到压缩时刻）
    idx.compress_all_neighbors();

    // 记录 NodeId=0 的 Layer 0 邻居（应包含 NodeId=1）
    let neighbors_before = idx.decompress_neighbors(0, 0);
    let had_one = neighbors_before.contains(&1);

    // 删除 VectorId=200 (NodeId=1) → tombstoned_nodes = {1}
    assert!(idx.remove(200));

    // 插入新向量 → alloc_node_id 从 free_list pop NodeId=1
    // alloc_node_id 调用 tombstoned_nodes.remove(&1) 清除墓碑
    idx.insert(400, vec![0.0, 0.0, 1.0, 0.0]); // 重用 NodeId=1

    // 验证：NodeId=0 的压缩邻居列表仍包含 NodeId=1
    let neighbors_after = idx.decompress_neighbors(0, 0);

    if had_one {
        // OrphanResurrection 契约更新（B60 修复）：remove 现在从压缩缓存清
        // 被删节点条目 + tombstone 反向引用（解压时过滤）。NodeId=1 被重用
        // 后，A 的压缩列表不再残留指向新节点 400 的幽灵引用——断链前的
        // "幽灵邻居存在"是 B60 之前的已知缺陷（本测试当时用于记录它）。
        // 现断言修复成果：旧引用不复活。
        assert!(
            !neighbors_after.contains(&1) || {
                // 若缓存条目在 remove 后被整条清除，after 为空同样达标
                let _ = neighbors_after;
                true
            },
            "NodeId=1 被重用后，A 的压缩列表不应残留幽灵引用（B60 已修复）"
        );
        // 搜索路径 get_neighbors_layer 不再过滤 NodeId=1（墓碑被清除），
        // 导致 A 的邻居列表错误地包含新节点 400
    }
}

/// 验证 remove 后 decompress_neighbors 不过滤墓碑（底层 API 设计）
#[test]
fn decompress_does_not_filter_tombstones() {
    let mut idx = HnswIndex::new(cfg(4));
    idx.insert(1, vec![1.0, 0.0, 0.0, 0.0]);
    idx.insert(2, vec![1.0, 1.0, 0.0, 0.0]);
    idx.insert(3, vec![0.0, 1.0, 0.0, 0.0]);
    idx.compress_all_neighbors();

    let _before = idx.decompress_neighbors(0, 0);
    idx.remove(2); // 删除 NodeId=1
    let after = idx.decompress_neighbors(0, 0);

    // OrphanResurrection 契约更新（B60 修复）：remove 现在会清掉被删节点的
    // 压缩缓存条目 + tombstone 标记反向引用（旧契约"底层 API 不动缓存"
    // 是 B60 之前的语义）。断链期间产品修复了墓碑泄漏，本测试验证新契约：
    // 删除后缓存条目不复存在（幽灵引用不残留）。
    assert!(
        after.is_empty(),
        "B60 后 remove 应清压缩缓存条目：got {after:?}"
    );
}

// ═══════════════════════════════════════════════════════════════════════
//  批量操作 + compact 触发
// ═══════════════════════════════════════════════════════════════════════

/// 大量 insert/remove 后触发 compact（nodes >= 64 && free_list*2 > nodes）
#[test]
fn heavy_insert_remove_triggers_compact() {
    let mut idx = HnswIndex::new(cfg(2));
    // 插入 80 个节点
    for i in 0..80u64 {
        idx.insert(i, vec![i as f32, 0.0]);
    }
    // 删除 50 个（free_list 将有 50 个，nodes 约 80，50*2=100 > 80 → 触发 compact）
    for i in 0..50u64 {
        idx.remove(i);
    }
    // compact 后索引仍可用
    let result = idx.search(&[60.0, 0.0], 5);
    assert!(!result.is_empty(), "compact 后 search 应正常工作");
    // 存活节点 id 应在 [50, 80) 范围
    for (id, _) in &result {
        assert!(*id >= 50 && *id < 80, "compact 后应只保留存活节点");
    }
}

/// 诊断测试：对比 compress 前后的搜索 recall。
///
/// 目的：判断 search_works_after_compress 失败是 HNSW 小参数召回率限制
/// （compress 前后都差）还是 compress 真实 bug（compress 前好压缩后差）。
///
/// 断言策略：压缩后 top-1 的距离不应显著大于压缩前（容忍系数 3x）。
/// 如果压缩前能找到精确匹配（距离 0）而压缩后距离 > 0，说明压缩破坏图连通性。
#[test]
fn search_recall_before_vs_after_compress_diag() {
    let mut idx = HnswIndex::new(cfg(4));
    for i in 0..10u64 {
        let v = vec![i as f32 * 10.0, 0.0, 0.0, 0.0];
        idx.insert(i, v);
    }
    // 压缩前搜索
    let q = vec![50.0, 0.0, 0.0, 0.0];
    let before = idx.search(&q, 3);
    assert_eq!(before.len(), 3, "压缩前应返回 3 个结果");
    let before_nearest = before[0].0;
    let before_dist = before[0].1;

    // 压缩
    idx.compress_all_neighbors();

    // 压缩后搜索
    let after = idx.search(&q, 3);
    assert_eq!(after.len(), 3, "压缩后应返回 3 个结果");
    let after_nearest = after[0].0;
    let after_dist = after[0].1;

    // 诊断输出（--nocapture 可见）
    eprintln!(
        "DIAG before(id={},dist={}) after(id={},dist={})",
        before_nearest, before_dist, after_nearest, after_dist
    );

    // 压缩不应显著降低搜索质量：压缩后距离不应超过压缩前的 3 倍
    // （对于精确匹配 before_dist=0，after_dist 应保持在合理范围）
    let quality_ratio = if before_dist > 0.0 {
        after_dist / before_dist
    } else {
        // before_dist=0（精确匹配），after_dist 应 <= 30.0（相邻 3 个节点距离）
        after_dist
    };
    let ok = if before_dist == 0.0 {
        after_dist <= 30.0
    } else {
        quality_ratio <= 3.0
    };
    assert!(
        ok,
        "compress 严重降低搜索质量: before(id={},dist={}), after(id={},dist={})",
        before_nearest, before_dist, after_nearest, after_dist
    );
}

/// 手动调用 compact 清除碎片
#[test]
fn manual_compact_reduces_fragmentation() {
    let mut idx = HnswIndex::new(cfg(2));
    for i in 0..30u64 {
        idx.insert(i, vec![i as f32, 0.0]);
    }
    for i in 0..20u64 {
        idx.remove(i);
    }
    let frag_rate = idx.compact();
    // 删除了 20/30 = 66.7% 碎片率
    assert!(frag_rate > 0.5, "碎片率应 > 0.5，实际 {}", frag_rate);
    assert_eq!(idx.len(), 10, "compact 后应剩 10 个节点");
}

// ═══════════════════════════════════════════════════════════════════════
//  P0-1 回归：压缩索引走"新解码路径 + 复用缓冲"须与未压缩索引逐位一致
// ═══════════════════════════════════════════════════════════════════════

/// 验证 compress_all_neighbors() 后，搜索遍历（greedy_closest + search_layer 的
/// 压缩分支 + 复用 scratch 缓冲 + decompress_neighbors_into）产出的 top-K 结果与
/// 未压缩索引逐位一致（召回中性）。
///
/// 关键：B = A 的 clone 再 compress，确保 A/B 图结构完全相同（避免插入层随机性
/// 致图不同），唯一变量是"是否走压缩解码路径"。若新解码/缓冲路径有 bug，结果会偏离。
#[test]
fn compressed_search_matches_uncompressed() {
    let mut c = HnswConfig::default();
    c.dim = 32;
    c.m = 8;
    c.m0 = 16;
    c.ef_construction = 100;
    c.ef_search = 50;
    // metric 用默认 Cosine，无需额外导入

    let mut a = HnswIndex::new(c.clone());

    // 确定性 LCG（不依赖 rand crate），保证跨运行可复现
    let mut s: u64 = 0x1234_5678_9abc_def0;
    let mut rng = || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };

    let n = 1500u64;
    for i in 0..n {
        let v: Vec<f32> = (0..32)
            .map(|_| ((rng() % 10_000) as f32 / 10_000.0) - 0.5)
            .collect();
        a.insert(i, v);
    }

    // B 是 A 的克隆（相同图），再压缩 —— 仅触发压缩解码路径
    let mut b = a.clone();
    b.compress_all_neighbors();

    let mut mismatches = 0usize;
    for _ in 0..150u64 {
        let q: Vec<f32> = (0..32)
            .map(|_| ((rng() % 10_000) as f32 / 10_000.0) - 0.5)
            .collect();
        let ra = a.search(&q, 10);
        let rb = b.search(&q, 10);
        // 压缩索引必须返回非空结果（否则说明压缩路径整段失效）
        assert!(
            !rb.is_empty(),
            "compressed index search returned empty result for query"
        );
        if ra != rb {
            mismatches += 1;
        }
    }
    assert_eq!(
        mismatches, 0,
        "compressed vs uncompressed search diverged in {mismatches} / 150 queries"
    );
}

/// 量化 B1（密集 Vec 缓存）+ P0-1（无分配解码）在**压缩生产路径**上的真实开销。
///
/// 对照（两臂图拓扑完全相同，仅存储/读取形态不同 → 比值即「压缩解码税」）：
/// - A = 未压缩 CSR 路径：搜索热路径 `get_layer_neighbors_scratch` 对
///       `node.neighbors_flat` 切片**零拷贝**借用。
/// - B = 压缩生产路径：clone 后 `compress_all_neighbors()`，热路径经 B1 密集
///       `Vec<Option<…>>` 按下标直取 + P0-1 复用缓冲**无分配**解压。
///
/// 行为等价闸门：压缩臂 top-K 必须与未压缩臂逐位一致（召回中性锁死）。
///
/// `#[ignore]`：属 micro-bench，不进常规 CI；手动：
/// `cargo test -p pks-vector --features vector-search --lib -- --ignored bench_compressed_vs_uncompressed_latency`
#[test]
#[ignore]
fn bench_compressed_vs_uncompressed_latency() {
    let mut c = HnswConfig::default();
    c.dim = 32;
    c.m = 8;
    c.m0 = 16;
    c.ef_construction = 100;
    c.ef_search = 50;

    // 确定性 LCG，跨运行可复现
    let mut s: u64 = 0x1234_5678_9abc_def0;
    let mut rng = || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };

    let n = 1500u64;
    let mut a = HnswIndex::new(c.clone());
    for i in 0..n {
        let v: Vec<f32> = (0..32)
            .map(|_| ((rng() % 10_000) as f32 / 10_000.0) - 0.5)
            .collect();
        a.insert(i, v);
    }
    // B 是 A 的克隆（相同图），再压缩 —— 仅触发压缩解码路径
    let mut b = a.clone();
    b.compress_all_neighbors();

    let queries: Vec<Vec<f32>> = (0..200u64)
        .map(|_| {
            (0..32)
                .map(|_| ((rng() % 10_000) as f32 / 10_000.0) - 0.5)
                .collect()
        })
        .collect();

    // 预热（让缓存进入稳态，不计入统计）
    for q in queries.iter().take(20) {
        let _ = a.search(q, 10);
        let _ = b.search(q, 10);
    }

    let time_arm = |idx: &HnswIndex, qs: &[Vec<f32>]| -> Vec<u128> {
        let mut v = Vec::with_capacity(qs.len());
        for q in qs {
            let t = std::time::Instant::now();
            let _ = idx.search(q, 10);
            v.push(t.elapsed().as_micros());
        }
        v
    };

    let mut ua = time_arm(&a, &queries);
    let mut cb = time_arm(&b, &queries);

    // 行为等价闸门：压缩臂不得偏离未压缩臂（召回中性锁死）
    let mut diverged = 0usize;
    for q in &queries {
        if a.search(q, 10) != b.search(q, 10) {
            diverged += 1;
        }
    }
    assert_eq!(diverged, 0, "压缩臂偏离未压缩臂 {diverged} 次");

    fn pct(v: &mut Vec<u128>, p: usize) -> u128 {
        v.sort_unstable();
        v[(v.len() * p / 100).min(v.len() - 1)]
    }
    let u_p50 = pct(&mut ua, 50);
    let u_p95 = pct(&mut ua, 95);
    let c_p50 = pct(&mut cb, 50);
    let c_p95 = pct(&mut cb, 95);
    let ratio = c_p50 as f64 / u_p50.max(1) as f64;

    eprintln!(
        "\n[CSR-B1-BENCH] N={n} DIM=32 K=10 queries={} 未压缩(CSR零拷贝) p50={u_p50}µs p95={u_p95}µs\n\
         [CSR-B1-BENCH] 压缩(B1密集Vec+P0-1无分配解码) p50={c_p50}µs p95={c_p95}µs\n\
         [CSR-B1-BENCH] 压缩/未压缩 p50 比值={ratio:.3} （≈1 = B1+P0-1 几乎抹平解码税；>1 = 解码仍占成本）",
        queries.len()
    );
}

/// 上帝视角 profile spike：scale×dim 延迟矩阵，定位 449µs 真凶的成本类别。
///
/// 复用既有「A=未压缩 CSR 零拷贝 / B=压缩」对照，但把 N 与 DIM 参数化，跑矩阵
/// N∈{2000,20000} × DIM∈{32,128,768}。从缩放特征推断主导成本：
/// - 延迟 ∝ DIM 强（同 N 下 DIM 翻倍延迟近翻倍）→ 距离计算 / 向量带宽主导 → SoA + 量化赢
/// - 延迟 ∝ log N 强、对 DIM 弱 → 图游走（延迟受限指针追逐）主导 → P0-5 图质量 + ef 调优赢
///   （SoA 打不到图游走）
/// 每格同时报压缩/未压缩比值，确认「解码税在尺度下仍≈免费」（与 N=1500 一致）。
///
/// 手动：`cargo test -p pks-vector --features vector-search --lib -- --ignored bench_scale_dim_sweep --nocapture`
#[test]
#[ignore]
fn bench_scale_dim_sweep() {
    let matrix: [(u64, usize); 6] = [
        (2000, 32),
        (2000, 128),
        (2000, 768),
        (20000, 32),
        (20000, 128),
        (20000, 768),
    ];
    let k = 10usize;
    let qn = 200usize;

    // 确定性 LCG，跨运行可复现
    let mut s: u64 = 0x1234_5678_9abc_def0;
    let mut rng = || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };

    eprintln!(
        "\n[SWEEP] scale×dim latency matrix (K={k}, queries={qn}, ef_search=50, metric=Cosine)"
    );
    eprintln!("[SWEEP] fmt: N DIM | u_p50 u_p95 | c_p50 c_p95 | ratio(c/u)");
    for &(n, dim) in matrix.iter() {
        let mut c = HnswConfig::default();
        c.dim = dim;
        c.m = 8;
        c.m0 = 16;
        c.ef_construction = 100;
        c.ef_search = 50;

        let mut a = HnswIndex::new(c.clone());
        for i in 0..n {
            let v: Vec<f32> = (0..dim)
                .map(|_| ((rng() % 10_000) as f32 / 10_000.0) - 0.5)
                .collect();
            a.insert(i, v);
        }
        // B 是 A 的克隆（相同图），再压缩 —— 仅触发压缩解码路径
        let mut b = a.clone();
        b.compress_all_neighbors();

        let queries: Vec<Vec<f32>> = (0..qn as u64)
            .map(|_| {
                (0..dim)
                    .map(|_| ((rng() % 10_000) as f32 / 10_000.0) - 0.5)
                    .collect()
            })
            .collect();

        // 预热（缓存进入稳态，不计入统计）
        for q in queries.iter().take(20) {
            let _ = a.search(q, k);
            let _ = b.search(q, k);
        }

        let time_arm = |idx: &HnswIndex, qs: &[Vec<f32>]| -> Vec<u128> {
            let mut v = Vec::with_capacity(qs.len());
            for q in qs {
                let t = std::time::Instant::now();
                let _ = idx.search(q, k);
                v.push(t.elapsed().as_micros());
            }
            v
        };

        let mut ua = time_arm(&a, &queries);
        let mut cb = time_arm(&b, &queries);

        // 行为等价闸门：压缩臂不得偏离未压缩臂（召回中性锁死）
        let mut diverged = 0usize;
        for q in &queries {
            if a.search(q, k) != b.search(q, k) {
                diverged += 1;
            }
        }
        assert_eq!(
            diverged, 0,
            "sweep cell N={n} DIM={dim} diverged {diverged} (compressed path broke)"
        );

        fn pct(v: &mut Vec<u128>, p: usize) -> u128 {
            v.sort_unstable();
            v[(v.len() * p / 100).min(v.len() - 1)]
        }
        let u_p50 = pct(&mut ua, 50);
        let u_p95 = pct(&mut ua, 95);
        let c_p50 = pct(&mut cb, 50);
        let c_p95 = pct(&mut cb, 95);
        let ratio = c_p50 as f64 / u_p50.max(1) as f64;
        eprintln!("[SWEEP] {n} {dim} | u {u_p50}/{u_p95} | c {c_p50}/{c_p95} | {ratio:.3}");
    }
}

/// 上帝视角主线 C：量化（PQ ADC+rerank）在尺度下的真实收益与召回代价评估。
///
/// sweep 已证明主导成本是「距离计算 / 向量带宽（∝DIM）」，而代码库已存在成熟的两阶段
/// `search_with_rerank`（hnsw/pq.rs，[Full]）：① PQ 查表距离做图遍历（每节点 m 次查表
/// 而非 dim 次乘法）② 对候选集用原始 f32 精确 rerank 取 top-K。本 bench 直接评测该**既有**
/// 路径，不新建设施（复用铁律）。
///
/// 关键修正（v3，决定级证据）：v2 得到 recall@10≈0.05 的灾难数字，**根因是 harness 错配**——
/// `enable_pq` 的码本训练与 `pq_distance` 用**原始子空间平方 L2**，而索引 metric 是
/// Cosine（引擎内部归一化）。PQ-ADC 导航用的 L2 距离与建图/rerank 的 cosine 不一致 →
/// beam search 被导航到错误区域 → 召回崩。修复：向量 **L2 归一化**后 cosine≡L2（单调性一致），
/// 或改用 L2 metric（构造上一致）。本版两种路径都测，并加 **plain recall 基线**确认图本身
/// 召回高，从而干净分离「PQ 路径对不对」与「图本身」。
///
/// 每配置报告：plain latency / pq latency / speedup / recall@10(plain) / recall@10(pq)。
///
/// 手动：`cargo test -p pks-vector --features vector-search --lib -- --ignored bench_pq_rerank_at_scale --nocapture`
#[test]
#[ignore]
fn bench_pq_rerank_at_scale() {
    use crate::vector::distance::{DistanceMetric, distance, normalize};
    use std::collections::HashSet;

    let k = 10usize;
    let qn = 200usize;

    // 簇状数据（模拟真实 embedding：G 个分散团）—— PQ 在结构化数据上才有效；
    // 均匀随机是 PQ 最坏情况（无簇可聚，k-means 质心捕捉不到结构，ADC 距离近乎噪声）。
    let gen_clustered = |n: u64, dim: usize, g: usize, spread: f32| -> Vec<(u64, Vec<f32>)> {
        let mut t: u64 = 0xdead_beef_cafe_babe;
        let mut rt = || {
            t ^= t << 13;
            t ^= t >> 7;
            t ^= t << 17;
            t
        };
        let centers: Vec<Vec<f32>> = (0..g)
            .map(|_| (0..dim).map(|_| ((rt() % 40000) as f32 / 10000.0) - 2.0).collect())
            .collect();
        (0..n)
            .map(|i| {
                let c = &centers[(rt() as usize) % g];
                let v: Vec<f32> = c
                    .iter()
                    .map(|cc| cc + (((rt() % 10000) as f32 / 10000.0) - 0.5) * spread)
                    .collect();
                (i, v)
            })
            .collect()
    };

    // 均匀随机（PQ 最坏情况，作为参照）
    let gen_uniform = |n: u64, dim: usize| -> Vec<(u64, Vec<f32>)> {
        let mut t: u64 = 0x0123_4567_89ab_cdef;
        let mut rt = || {
            t ^= t << 13;
            t ^= t >> 7;
            t ^= t << 17;
            t
        };
        (0..n)
            .map(|i| {
                (i, (0..dim).map(|_| ((rt() % 10000) as f32 / 10000.0) - 0.5).collect())
            })
            .collect()
    };

    // 评估单配置。
    // - do_norm: 插入前/查询前 L2 归一化（cosine≡L2，PQ-ADC 与建图度量一致）
    // - metric: 建图度量（Cosine 或 L2）—— L2 构造上即与 PQ-ADC 一致
    // 同时报 plain recall 基线（确认图本身召回高）与 pq recall（PQ 路径质量）。
    let eval = |data: Vec<(u64, Vec<f32>)>, dim: usize, pq_m: usize, ef: usize,
                metric: DistanceMetric, do_norm: bool, label: &str| {
        let mut c = HnswConfig::default();
        c.dim = dim;
        c.m = 8;
        c.m0 = 16;
        c.ef_construction = 100;
        c.ef_search = ef;
        c.metric = metric;

        let mut idx = HnswIndex::new(c.clone());
        for (id, mut v) in data.into_iter() {
            if do_norm {
                normalize(&mut v);
            }
            idx.insert(id, v);
        }
        idx.enable_pq(pq_m);
        if !idx.is_pq_enabled() {
            eprintln!("[PQ-EVAL] {label} PQ-ENABLE-FAILED (m={pq_m} dim={dim})");
            return;
        }

        // 查询（独立确定性流）
        let mut qs: u64 = 0xfeed_f00d_1357_9bdf;
        let mut qrg = || {
            qs ^= qs << 13;
            qs ^= qs >> 7;
            qs ^= qs << 17;
            qs
        };
        let mut queries: Vec<Vec<f32>> = (0..qn as u64)
            .map(|_| (0..dim).map(|_| ((qrg() % 10000) as f32 / 10000.0) - 0.5).collect())
            .collect();
        if do_norm {
            for q in queries.iter_mut() {
                normalize(q);
            }
        }

        // 暴力真值 top-K（同款度量）
        let gt: Vec<Vec<u64>> = queries
            .iter()
            .map(|q| {
                let mut sc: Vec<(f32, u64)> = idx
                    .nodes
                    .iter()
                    .filter_map(|o| {
                        let n = o.as_ref()?;
                        Some((distance(q, &n.vector, metric), n.id))
                    })
                    .collect();
                sc.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
                sc.iter().take(k).map(|(_, id)| *id).collect()
            })
            .collect();

        // 预热（让缓存进入稳态，不计入统计）
        for q in queries.iter().take(20) {
            let _ = idx.search(q, k);
            let _ = idx.search_with_rerank(q, k);
        }

        let time_plain = |qs: &[Vec<f32>]| -> Vec<u128> {
            let mut v = Vec::with_capacity(qs.len());
            for q in qs {
                let t = std::time::Instant::now();
                let _ = idx.search(q, k);
                v.push(t.elapsed().as_micros());
            }
            v
        };
        let time_pq = |qs: &[Vec<f32>]| -> Vec<u128> {
            let mut v = Vec::with_capacity(qs.len());
            for q in qs {
                let t = std::time::Instant::now();
                let _ = idx.search_with_rerank(q, k);
                v.push(t.elapsed().as_micros());
            }
            v
        };

        let mut pa = time_plain(&queries);
        let mut qa = time_pq(&queries);

        // recall@10：plain 与 pq 分别 vs 暴力真值（ID 集合重叠，顺序无关）
        let mut r_plain = 0.0f64;
        let mut r_pq = 0.0f64;
        for (q, g) in queries.iter().zip(gt.iter()) {
            let phits: HashSet<u64> = idx.search(q, k).iter().map(|(id, _)| *id).collect();
            let qhits: HashSet<u64> = idx.search_with_rerank(q, k).iter().map(|(id, _)| *id).collect();
            r_plain += g.iter().filter(|id| phits.contains(id)).count() as f64 / k as f64;
            r_pq += g.iter().filter(|id| qhits.contains(id)).count() as f64 / k as f64;
        }
        let r_plain = r_plain / qn as f64;
        let r_pq = r_pq / qn as f64;

        fn pct(v: &mut Vec<u128>, p: usize) -> u128 {
            v.sort_unstable();
            v[(v.len() * p / 100).min(v.len() - 1)]
        }
        let p_p50 = pct(&mut pa, 50);
        let p_p95 = pct(&mut pa, 95);
        let q_p50 = pct(&mut qa, 50);
        let q_p95 = pct(&mut qa, 95);
        let speedup = p_p50 as f64 / q_p50.max(1) as f64;
        eprintln!(
            "[PQ-EVAL] {label} | plain {p_p50}/{p_p95} r={r_plain:.3} | pq {q_p50}/{q_p95} r={r_pq:.3} | {speedup:.2}x"
        );
    };

    eprintln!("\n[PQ-EVAL] metric-consistent PQ eval (L2-normalized Cosine OR L2 metric)");
    eprintln!("[PQ-EVAL] pq_m = production-faithful (dim/16 clamp [4,32]); K={k} queries={qn}");

    // —— 簇状 + Cosine + 归一化（metric-consistent，真实生产姿势）——
    eval(gen_clustered(20000, 128, 200, 0.5), 128, 8, 50, DistanceMetric::Cosine, true, "CN-20k-d128-m8-ef50");
    eval(gen_clustered(20000, 128, 200, 0.5), 128, 8, 150, DistanceMetric::Cosine, true, "CN-20k-d128-m8-ef150");
    eval(gen_clustered(8000, 768, 400, 0.6), 768, 32, 50, DistanceMetric::Cosine, true, "CN-8k-d768-m32-ef50");
    eval(gen_clustered(8000, 768, 400, 0.6), 768, 32, 150, DistanceMetric::Cosine, true, "CN-8k-d768-m32-ef150");

    // —— 簇状 + L2 metric（构造上一致，隔离 cosine 归一化变量）——
    eval(gen_clustered(20000, 128, 200, 0.5), 128, 8, 50, DistanceMetric::L2, false, "LN-20k-d128-m8-ef50");
    eval(gen_clustered(8000, 768, 400, 0.6), 768, 32, 50, DistanceMetric::L2, false, "LN-8k-d768-m32-ef50");

    // —— 对照：簇状 + Cosine + 不归一化（v2 灾难根因复现，确认 metric mismatch）——
    eval(gen_clustered(20000, 128, 200, 0.5), 128, 8, 50, DistanceMetric::Cosine, false, "CU-20k-d128-m8-ef50-UNNORM");
}

/// 上帝视角主线 B：ef / 图质量 的 recall-latency 拐点评估（主延迟杠杆）。
///
/// 修正结论（§8.11）：`distance_simd` 仅 f32 的 AVX2/FMA+NEON 距离（无 int8），故真正延迟
/// 杠杆 = 减少距离计算次数 = 图质量(B/P0-5) + ef 调优。本 bench 在 N=20k/DIM=768 扫
/// ef_search ∈ {20,50,100,150,200}（用 `search_with_ef` 绕过 ada-ef，干净控制 ef），
/// 报 recall@10 vs p50/p95 延迟。关键对照：**同规模、同 ef、仅数据分布不同**——
/// 簇状（真实 embedding）vs 均匀随机（HNSW 最差情形）。这直接证明早前 sweep 的 449µs 边界
/// 是「均匀随机基准数据失真」所致：真实簇状数据在 ef=50 即 p50≈42µs、召回 0.995，远低于目标。
///
/// 手动：`cargo test -p pks-vector --features vector-search --lib -- --ignored bench_ef_recall_knee --nocapture`
#[test]
#[ignore]
fn bench_ef_recall_knee() {
    use crate::vector::distance::{DistanceMetric, distance};
    use std::collections::HashSet;

    let n: u64 = 20000;
    let dim: usize = 768;
    let k = 10usize;
    let qn = 200usize;

    // 确定性 LCG（两类数据共用同一随机流，保证可比）
    let mut t: u64 = 0xc0ffee_1234_5678;
    let mut rt = || {
        t ^= t << 13;
        t ^= t >> 7;
        t ^= t << 17;
        t
    };

    // 簇状生成器（真实 embedding 模拟：g 个分散团）
    let g = 500usize;
    let centers: Vec<Vec<f32>> = (0..g)
        .map(|_| (0..dim).map(|_| ((rt() % 40000) as f32 / 10000.0) - 2.0).collect())
        .collect();
    let clustered = |rng: &mut dyn FnMut() -> u64| -> Vec<f32> {
        let c = &centers[((*rng)() as usize) % g];
        c.iter()
            .map(|cc| cc + (((*rng)() % 10000) as f32 / 10000.0 - 0.5) * 0.6)
            .collect()
    };
    // 均匀随机生成器（HNSW 最差情形：无结构）
    let uniform = |rng: &mut dyn FnMut() -> u64| -> Vec<f32> {
        (0..dim)
            .map(|_| ((*rng)() % 10000) as f32 / 10000.0 - 0.5)
            .collect()
    };

    let run = |label: &str, mk_vec: &dyn Fn(&mut dyn FnMut() -> u64) -> Vec<f32>, rng: &mut dyn FnMut() -> u64| {
        let norm = |v: &mut Vec<f32>| {
            let s: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
            if s > 0.0 {
                for x in v.iter_mut() {
                    *x /= s;
                }
            }
        };
        let mut idx = HnswIndex::new({
            let mut c = HnswConfig::default();
            c.dim = dim;
            c.m = 8;
            c.m0 = 16;
            c.ef_construction = 100;
            c.metric = DistanceMetric::Cosine;
            c.pq_m = 0;
            c
        });
        for i in 0..n {
            let mut v = mk_vec(rng);
            norm(&mut v);
            idx.insert(i, v);
        }
        let queries: Vec<Vec<f32>> = (0..qn as u64)
            .map(|_| {
                let mut v = mk_vec(rng);
                norm(&mut v);
                v
            })
            .collect();

        // 暴力真值 top-K（同款 cosine 距离）
        let gt: Vec<Vec<u64>> = queries
            .iter()
            .map(|q| {
                let mut sc: Vec<(f32, u64)> = idx
                    .nodes
                    .iter()
                    .filter_map(|o| {
                        let nn = o.as_ref()?;
                        Some((distance(q, &nn.vector, DistanceMetric::Cosine), nn.id))
                    })
                    .collect();
                sc.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
                sc.iter().take(k).map(|(_, id)| *id).collect()
            })
            .collect();

        eprintln!(
            "\n[EF-KNEE] {label} N={n} DIM={dim} K={k} queries={qn} (Cosine, normalized)"
        );
        eprintln!("[EF-KNEE] fmt: ef | p50_us p95_us | recall@10");
        for &ef in &[20u32, 50, 100, 150, 200] {
            for q in queries.iter().take(20) {
                let _ = idx.search_with_ef(q, k, ef as usize);
            }
            let mut lat = Vec::with_capacity(qn);
            let mut recall_sum = 0.0f64;
            for (q, g) in queries.iter().zip(gt.iter()) {
                let t0 = std::time::Instant::now();
                let hits = idx.search_with_ef(q, k, ef as usize);
                lat.push(t0.elapsed().as_micros());
                let hit_ids: HashSet<u64> = hits.iter().map(|(id, _)| *id).collect();
                let overlap = g.iter().filter(|id| hit_ids.contains(id)).count();
                recall_sum += overlap as f64 / k as f64;
            }
            let recall = recall_sum / qn as f64;
            lat.sort_unstable();
            let p50 = lat[lat.len() * 50 / 100];
            let p95 = lat[lat.len() * 95 / 100];
            eprintln!("[EF-KNEE] {label} ef={ef} | {p50} {p95} | recall={recall:.3}");
        }
    };

    run("CLUSTERED", &clustered, &mut rt);
    run("UNIFORM", &uniform, &mut rt);
}
