use std::collections::HashMap;

use super::super::types::{NodeAddr, NodeId};

use super::types::{ShardId, ShardMap, ShardPlacement};

/// FNV-1a 32-bit 哈希
///
/// 使用固定种子确保集群内各节点计算结果一致。
pub(super) fn fnv_hash(data: &[u8]) -> u32 {
    let mut hash: u32 = 2166136261;
    for byte in data {
        hash ^= *byte as u32;
        hash = hash.wrapping_mul(16777619);
    }
    hash
}

// ────────────────────────────────────────────────────────────────────────────────
// ShardMap 构建工具
// ────────────────────────────────────────────────────────────────────────────────

/// 从节点地址列表自动构建分片映射（轮询分配 Leader）
///
/// 例如 3 节点 × 4 分片：
/// - shard-0 → leader=node1, followers=[node2, node3]
/// - shard-1 → leader=node2, followers=[node3, node1]
/// - shard-2 → leader=node3, followers=[node1, node2]
/// - shard-3 → leader=node1, followers=[node2, node3]
///
/// **D4 rack-aware**：当节点带 `rack_id` 时，尽量把副本分散到不同 rack
///（每个 shard 的 leader + followers 跨 rack，避免单 rack 故障丢副本）。
/// 无 rack 信息时退化为原 round-robin。
pub fn build_default_shard_map(
    shard_count: u32,
    nodes: &[NodeAddr],
    replication_factor: usize,
) -> ShardMap {
    let mut map = ShardMap::new();

    if nodes.is_empty() || shard_count == 0 {
        return map;
    }

    // D4：检测是否有机架信息。任一节点带 rack_id 即启用 rack-aware 模式。
    let has_rack = nodes.iter().any(|n| n.rack_id.is_some());
    let replica_needed = replication_factor.saturating_sub(1).min(nodes.len() - 1);

    for i in 0..shard_count {
        let leader_idx = (i % nodes.len() as u32) as usize;
        let leader = nodes[leader_idx].id;

        let followers: Vec<NodeId> = if has_rack {
            // rack-aware：优先选与 leader 不同 rack 的节点；同 rack 仅作回退。
            let leader_rack = nodes[leader_idx].rack_id.clone();
            // 按节点顺序排列候选，跨 rack 优先，最后补同 rack。
            let mut candidates: Vec<usize> =
                (0..nodes.len()).filter(|idx| *idx != leader_idx).collect();
            // 稳定排序：不同 rack 排前（rack 不同 → 0，相同 → 1）
            candidates.sort_by_key(|&idx| nodes[idx].rack_id.as_ref() == leader_rack.as_ref());
            // 轮转起点保证不同 shard 的 follower 分布有差异
            let offset = (i as usize) % candidates.len().max(1);
            let rotated: Vec<usize> = candidates
                .iter()
                .cycle()
                .skip(offset)
                .take(candidates.len())
                .copied()
                .collect();
            rotated
                .into_iter()
                .take(replica_needed)
                .map(|idx| nodes[idx].id)
                .collect()
        } else {
            // 无 rack 信息：退化为 round-robin（从 leader 之后开始轮转）
            nodes
                .iter()
                .enumerate()
                .cycle()
                .skip(leader_idx + 1)
                .filter(|(idx, _)| *idx != leader_idx)
                .take(replica_needed)
                .map(|(_, node)| node.id)
                .collect()
        };

        map.insert(ShardPlacement::new(ShardId::new(i), leader, followers));
    }

    map
}

/// 构建负载感知的分片映射（D6-4）。
///
/// 与 `build_default_shard_map` 的区别：Leader 分配按 `node_loads` 加权——
/// 负载低的节点优先当 Leader，负载高的节点靠后排。Follower 选择沿用 rack-aware 逻辑。
///
/// `node_loads` 缺失的节点按 load=0 处理（视为空闲）。
/// 若 `node_loads` 为空则退化为 `build_default_shard_map`。
pub fn build_load_aware_shard_map(
    shard_count: u32,
    nodes: &[NodeAddr],
    replication_factor: usize,
    node_loads: &HashMap<NodeId, u64>,
) -> ShardMap {
    if node_loads.is_empty() {
        return build_default_shard_map(shard_count, nodes, replication_factor);
    }

    let mut map = ShardMap::new();
    if nodes.is_empty() || shard_count == 0 {
        return map;
    }

    // 按负载升序排列节点索引（负载低 → 优先当 leader）。
    let mut sorted: Vec<usize> = (0..nodes.len()).collect();
    sorted.sort_by_key(|&idx| node_loads.get(&nodes[idx].id).copied().unwrap_or(0));

    let has_rack = nodes.iter().any(|n| n.rack_id.is_some());
    let replica_needed = replication_factor.saturating_sub(1).min(nodes.len() - 1);

    for i in 0..shard_count {
        // Leader 从排序后的节点列表中 round-robin 选取——负载低的先轮到。
        let leader_idx = sorted[(i as usize) % nodes.len()];
        let leader = nodes[leader_idx].id;

        let followers: Vec<NodeId> = if has_rack {
            let leader_rack = nodes[leader_idx].rack_id.clone();
            let mut candidates: Vec<usize> =
                (0..nodes.len()).filter(|idx| *idx != leader_idx).collect();
            candidates.sort_by_key(|&idx| nodes[idx].rack_id.as_ref() == leader_rack.as_ref());
            let offset = (i as usize) % candidates.len().max(1);
            candidates
                .iter()
                .cycle()
                .skip(offset)
                .take(candidates.len())
                .copied()
                .take(replica_needed)
                .map(|idx| nodes[idx].id)
                .collect()
        } else {
            nodes
                .iter()
                .enumerate()
                .cycle()
                .skip(leader_idx + 1)
                .filter(|(idx, _)| *idx != leader_idx)
                .take(replica_needed)
                .map(|(_, node)| node.id)
                .collect()
        };

        map.insert(ShardPlacement::new(ShardId::new(i), leader, followers));
    }

    map
}

// ────────────────────────────────────────────────────────────────────────────────
