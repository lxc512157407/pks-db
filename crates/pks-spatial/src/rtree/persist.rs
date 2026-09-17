//! R-Tree 持久化（.pksr 格式）
//!
//! 将 R-Tree 索引序列化到磁盘，支持跨会话加载。
//!
//! 文件格式：
//! ```text
//! [8B magic "PKSR\0\0"] [1B version] [postcard payload...]
//! ```
//!
//! 设计：
//! - 使用 postcard（项目标准序列化库，替代已移除的 bincode）
//! - 序列化精简结构 `RTreeSnapshot`，排除 free_list（加载时重建）
//! - magic + version 头保证前向兼容（后续升级可加迁移层）
//!
//! 使用场景：
//! - 空间索引在 WAL checkpoint 后落盘，下次启动直接 mmap/load
//! - 冷热分层时索引随 region 迁移

use std::collections::HashSet;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::types::{NodeId, RTreeConfig, RTreeIndex, RTreeNode, RowId};

/// .pksr 文件 magic（"PKSR" + 2 字节保留）
const MAGIC: &[u8; 6] = b"PKSR\0\0";
/// 当前格式版本
const FORMAT_VERSION: u8 = 1;

/// 精简快照：仅持久化有效数据，排除 free_list（加载时重建）
#[derive(Serialize, Deserialize)]
struct RTreeSnapshot {
    /// 有效节点列表（已过滤掉 None 空位）
    nodes: Vec<(NodeId, RTreeNode)>,
    /// 根节点 ID
    root: Option<NodeId>,
    /// 配置
    config: RTreeConfig,
    /// 惰性删除墓碑
    tombstoned: HashSet<RowId>,
    /// 树高
    height: usize,
    /// 条目总数（不含墓碑）
    count: usize,
}

impl RTreeIndex {
    /// 将索引保存到 .pksr 文件
    ///
    /// 序列化过程：
    /// 1. 从 `nodes` 中过滤掉 None 空位（free_list 回收的槽）
    /// 2. postcard 序列化精简快照
    /// 3. 写入 magic + version + payload
    pub fn save_to_path(&self, path: &Path) -> Result<(), String> {
        // 过滤有效节点
        let nodes: Vec<(NodeId, RTreeNode)> = self
            .nodes
            .iter()
            .enumerate()
            .filter_map(|(i, n)| n.as_ref().map(|node| (i as NodeId, node.clone())))
            .collect();

        let snapshot = RTreeSnapshot {
            nodes,
            root: self.root,
            config: self.config.clone(),
            tombstoned: self.tombstoned.clone(),
            height: self.height,
            count: self.count,
        };

        let payload =
            postcard::to_allocvec(&snapshot).map_err(|e| format!("serialization failed: {e}"))?;

        // 写入文件：magic + version + payload
        let mut file_content = Vec::with_capacity(MAGIC.len() + 1 + payload.len());
        file_content.extend_from_slice(MAGIC);
        file_content.push(FORMAT_VERSION);
        file_content.extend_from_slice(&payload);

        std::fs::write(path, &file_content)
            .map_err(|e| format!("failed to write file {:?}: {e}", path))?;
        Ok(())
    }

    /// 从 .pksr 文件加载索引
    ///
    /// 反序列化过程：
    /// 1. 读取文件，校验 magic + version
    /// 2. postcard 反序列化快照
    /// 3. 重建 nodes Vec（恢复 None 空位到 free_list）
    pub fn load_from_path(path: &Path) -> Result<Self, String> {
        let file_content =
            std::fs::read(path).map_err(|e| format!("failed to read file {:?}: {e}", path))?;

        // 校验最小长度
        if file_content.len() < MAGIC.len() + 1 {
            return Err(format!(
                "file too short ({} bytes); not a valid .pksr file",
                file_content.len()
            ));
        }

        // 校验 magic（长度已在上方 ≥ MAGIC.len()+1 保证，get 兜底防御）
        if file_content.get(..MAGIC.len()) != Some(MAGIC) {
            return Err("magic mismatch; not a valid .pksr file".into());
        }

        // 校验版本
        let Some(&version) = file_content.get(MAGIC.len()) else {
            return Err("file too short; missing version byte".into());
        };
        if version != FORMAT_VERSION {
            return Err(format!(
                "unsupported .pksr version: {} (currently supported: {})",
                version, FORMAT_VERSION
            ));
        }

        // 反序列化 payload
        let payload = file_content
            .get(MAGIC.len() + 1..)
            .ok_or("file too short; missing payload")?;
        let snapshot: RTreeSnapshot =
            postcard::from_bytes(payload).map_err(|e| format!("deserialization failed: {e}"))?;

        // FIX 2026-09-17: 槽位向量内存预算门（fuzz_spatial_pksr 发现的 OOM——BUG）
        // max_id 来自损坏文件，取值可达 u32::MAX；`vec![None; max_id+1]` 会试图
        // 分配 max_id * size_of::<Option<RTreeNode>>()（~56B/槽）→ 2^31 槽 ≈ 119GB。
        // 门按字节预算（256MB）而非槽位数：语义是"加载一个索引不许吃超过 256MB 的槽位内存"，
        // 与 RTreeNode 结构未来增减字段解耦。合法树不受影响（100 万节点也只占 ~56MB 槽位）。
        let max_id = snapshot.nodes.iter().map(|(id, _)| *id).max().unwrap_or(0);
        let slot_count = max_id as usize + 1;
        let slots_bytes = slot_count.saturating_mul(std::mem::size_of::<Option<RTreeNode>>());
        const MAX_SLOTS_BYTES: usize = 256 * 1024 * 1024;
        if slots_bytes > MAX_SLOTS_BYTES {
            return Err(format!(
                "corrupt .pksr: node id {max_id} implies {slots_bytes} bytes of node slots, \
                 exceeding the {MAX_SLOTS_BYTES}-byte load budget"
            ));
        }
        let mut nodes: Vec<Option<RTreeNode>> = vec![None; slot_count];
        let mut free_list: Vec<NodeId> = Vec::new();

        for (id, node) in &snapshot.nodes {
            // id ≤ max_id 由 nodes 容量保证；get_mut 兜底损坏快照跳过
            if let Some(slot) = nodes.get_mut(*id as usize) {
                *slot = Some(node.clone());
            }
        }

        // 扫描空位，填充 free_list（倒序，pop 时复用小 ID）
        for (i, n) in nodes.iter().enumerate().rev() {
            if n.is_none() && i <= max_id as usize {
                free_list.push(i as NodeId);
            }
        }

        Ok(Self {
            nodes,
            root: snapshot.root,
            config: snapshot.config,
            free_list,
            tombstoned: snapshot.tombstoned,
            height: snapshot.height,
            count: snapshot.count,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::geom::Mbr;
    use tempfile::NamedTempFile;

    /// 构建一棵有数据的树用于持久化测试
    fn build_test_tree() -> RTreeIndex {
        let mut tree = RTreeIndex::default();
        for i in 0..300u32 {
            let x = (i % 17) as f64;
            let y = (i % 13) as f64;
            tree.insert(i as RowId, Mbr::from_point([x, y]));
        }
        // 删几个，让墓碑也参与序列化
        tree.delete(5);
        tree.delete(10);
        tree
    }

    #[test]
    fn test_save_load_roundtrip() {
        let tree = build_test_tree();
        let tmp = NamedTempFile::new().unwrap();
        let path = tmp.path();

        tree.save_to_path(path).expect("保存应成功");
        let loaded = RTreeIndex::load_from_path(path).expect("加载应成功");

        assert_eq!(loaded.len(), tree.len());
        assert_eq!(loaded.height(), tree.height());
        assert_eq!(loaded.node_count(), tree.node_count());
        assert_eq!(loaded.root_mbr(), tree.root_mbr());
    }

    #[test]
    fn test_save_load_preserves_search() {
        let tree = build_test_tree();
        let tmp = NamedTempFile::new().unwrap();
        let path = tmp.path();

        // 原始树的查询结果
        let query = Mbr::from_rect([0.0, 0.0, 5.0, 5.0]);
        let original_hits = tree.search_window(&query);

        tree.save_to_path(path).expect("保存应成功");
        let loaded = RTreeIndex::load_from_path(path).expect("加载应成功");

        // 加载后查询结果应一致
        let loaded_hits = loaded.search_window(&query);
        assert_eq!(
            loaded_hits.len(),
            original_hits.len(),
            "持久化前后查询结果数量应一致"
        );
    }

    #[test]
    fn test_save_load_preserves_tombstone() {
        let mut tree = RTreeIndex::default();
        tree.insert(0, Mbr::from_point([1.0, 1.0]));
        tree.insert(1, Mbr::from_point([2.0, 2.0]));
        tree.insert(2, Mbr::from_point([3.0, 3.0]));
        tree.delete(1); // 墓碑

        let tmp = NamedTempFile::new().unwrap();
        tree.save_to_path(tmp.path()).expect("保存应成功");
        let loaded = RTreeIndex::load_from_path(tmp.path()).expect("加载应成功");

        assert_eq!(loaded.len(), 2); // count 不含墓碑
                                         // 查询不应返回已删除的 rowid=1
        let hits = loaded.search_window(&Mbr::from_rect([0.0, 0.0, 10.0, 10.0]));
        assert!(!hits.contains(&1), "加载后墓碑仍应生效");
        assert!(hits.contains(&0));
        assert!(hits.contains(&2));
    }

    #[test]
    fn test_load_invalid_magic() {
        let tmp = NamedTempFile::new().unwrap();
        std::fs::write(tmp.path(), b"WRONG!\0\0\x01payload").unwrap();
        let result = RTreeIndex::load_from_path(tmp.path());
        assert!(result.is_err());
        assert!(
            result.unwrap_err().contains("magic"),
            "应报 magic 不匹配错误"
        );
    }

    #[test]
    fn test_load_too_short() {
        let tmp = NamedTempFile::new().unwrap();
        std::fs::write(tmp.path(), b"ab").unwrap();
        let result = RTreeIndex::load_from_path(tmp.path());
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(
            err.contains("too short") || err.contains("过短"),
            "实际错误消息: {err}"
        );
    }

    #[test]
    fn test_load_corrupt_huge_node_id_rejected_not_oom() {
        // FIX 2026-09-17 回归：畸形快照携带 u32 级 NodeId 时必须结构化 Err，
        // 不得 OOM/abort（fuzz_spatial_pksr libFuzzer malloc(2.3GB) 的根因）。
        let snapshot = RTreeSnapshot {
            nodes: vec![(u32::MAX, RTreeNode::new_leaf())],
            root: Some(u32::MAX),
            config: RTreeConfig::default(),
            tombstoned: HashSet::new(),
            height: 1,
            count: 0,
        };
        let payload = postcard::to_allocvec(&snapshot).unwrap();
        let mut file = Vec::with_capacity(MAGIC.len() + 1 + payload.len());
        file.extend_from_slice(MAGIC);
        file.push(FORMAT_VERSION);
        file.extend_from_slice(&payload);

        let tmp = NamedTempFile::new().unwrap();
        std::fs::write(tmp.path(), &file).unwrap();
        let result = RTreeIndex::load_from_path(tmp.path());
        let err = result.expect_err("巨大 NodeId 必须被内存预算门拒绝");
        assert!(
            err.contains("load budget"),
            "实际错误消息: {err}"
        );
    }

    #[test]
    fn test_save_load_empty_tree() {
        let tree = RTreeIndex::default();
        let tmp = NamedTempFile::new().unwrap();

        tree.save_to_path(tmp.path()).expect("保存空树应成功");
        let loaded = RTreeIndex::load_from_path(tmp.path()).expect("加载空树应成功");

        assert!(loaded.is_empty());
        assert_eq!(loaded.len(), 0);
        assert_eq!(loaded.height(), 0);
        assert_eq!(loaded.root_mbr(), None);
    }

    #[test]
    fn test_save_load_triggers_split() {
        // 构建一棵触发分裂的多层树，验证层级结构持久化
        let mut tree = RTreeIndex::default();
        for i in 0..500u32 {
            let x = (i % 30) as f64;
            let y = (i / 30) as f64;
            tree.insert(i as RowId, Mbr::from_point([x, y]));
        }
        assert!(tree.height() >= 2, "测试前提：应有至少两层");

        let tmp = NamedTempFile::new().unwrap();
        tree.save_to_path(tmp.path()).expect("保存应成功");
        let loaded = RTreeIndex::load_from_path(tmp.path()).expect("加载应成功");

        assert_eq!(loaded.height(), tree.height());
        assert_eq!(loaded.node_count(), tree.node_count());
        assert_eq!(loaded.len(), tree.len());
    }
}
