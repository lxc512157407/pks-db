//! pks-graph 图域 Proptest（plan41.1 §3.2 Proptest 补缺，2026-09-18 R17）
//!
//! 被测：GraphStore（CSR + delta + 墓碑三层结构）与 match_pattern（Cypher 子集引擎）。
//!
//! 不变式分层：
//!   A. 结构一致性——任意边集下 batch 构建与逐条 add 等价、
//!      out/in 邻接表互为镜像、remove + compact 不改变活边可观测面；
//!   B. 守恒——任意删边序列后 edge_count == 活边数（含双删路径）、
//!      serialize → deserialize 全量往返（冻结/非冻结两态）；
//!   C. 引擎正确性——1-hop 匹配 = 邻接表暴力枚举（金标准对照）、
//!      无边 pattern + where = 标签集暴力过滤（批 18 修复的语义锚）。

use std::collections::{BTreeMap, BTreeSet, HashSet};

use proptest::prelude::*;

use pks_common::column_value::ColumnValue;
use pks_graph::storage::graph_store::pattern::{
    CompareOp, EdgePattern, FilterExpr, GraphPattern, NodePattern, PropValue,
};
use pks_graph::storage::graph_store::types::{EdgeDir, GraphStore};

const MAX_VID: u64 = 5;
const VERTEX_LABELS: [&str; 2] = ["L0", "L1"];
const EDGE_LABELS: [&str; 3] = ["", "E0", "E1"]; // 空 = 无标签边

fn vid_label(vid: u64) -> &'static str {
    VERTEX_LABELS[(vid % 2) as usize]
}

fn edge_label(idx: u8) -> &'static str {
    EDGE_LABELS[idx as usize]
}

type ArbEdges = Vec<(u8, u8, u8)>;

fn arb_edges() -> impl Strategy<Value = ArbEdges> {
    proptest::collection::vec((0u8..=5, 0u8..=5, 0u8..3), 0..20)
}

/// 逐条 add 构建（显式建顶点带标签，可选冻结）
fn build_sequential(edges: &[(u8, u8, u8)], freeze: bool) -> GraphStore {
    let mut g = GraphStore::new();
    for vid in 0..=MAX_VID {
        g.add_vertex(vid, vid_label(vid));
    }
    for &(s, d, l) in edges {
        g.add_edge(s as u64, d as u64, edge_label(l));
    }
    if freeze {
        g.freeze();
    }
    g
}

type Snapshot = BTreeMap<u64, Vec<(u64, u64)>>;

fn snapshot_out(g: &GraphStore) -> Snapshot {
    let mut out = BTreeMap::new();
    for vid in 0..=MAX_VID {
        let mut row: Vec<(u64, u64)> = g
            .out_neighbors_all(vid)
            .iter()
            .map(|t| (t.dst, t.edge_id))
            .collect();
        row.sort_unstable();
        out.insert(vid, row);
    }
    out
}

fn snapshot_in(g: &GraphStore) -> Snapshot {
    let mut out = BTreeMap::new();
    for vid in 0..=MAX_VID {
        let mut row: Vec<(u64, u64)> = g
            .in_neighbors_all(vid)
            .iter()
            .map(|t| (t.dst, t.edge_id))
            .collect();
        row.sort_unstable();
        out.insert(vid, row);
    }
    out
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// A1：batch 构建 ≡ 逐条 add 构建（冻结态可观测面全等）
    #[test]
    fn build_from_edges_matches_sequential(edges in arb_edges()) {
        let batch = GraphStore::build_from_edges(&triples(&edges));
        let seq = build_sequential(&edges, true);
        prop_assert_eq!(snapshot_out(&batch), snapshot_out(&seq));
        prop_assert_eq!(snapshot_in(&batch), snapshot_in(&seq));
        prop_assert_eq!(batch.edge_count(), seq.edge_count());
        prop_assert_eq!(batch.edge_count(), edges.len() as u64);
        if edges.is_empty() {
            prop_assert_eq!(batch.vertex_count(), 0, "空边不建幻影顶点（BATCH4-🔴-4 契约）");
        }
    }

    /// A2：out/in 镜像一致——出边表每条 (s→d, id) 在入边表 (d→s, id) 有镜像
    #[test]
    fn out_in_mirror_consistent(edges in arb_edges(), freeze in any::<bool>()) {
        let g = build_sequential(&edges, freeze);
        for vid in 0..=MAX_VID {
            let out: BTreeSet<(u64, u64)> = g
                .out_neighbors_all(vid)
                .iter()
                .map(|t| (t.dst, t.edge_id))
                .collect();
            for (dst, id) in out {
                let mirrored = g
                    .in_neighbors_all(dst)
                    .iter()
                    .any(|t| t.edge_id == id && t.dst == vid);
                prop_assert!(mirrored, "出边 {vid}->{dst} id={id} 无入边镜像");
            }
        }
    }

    /// B1：任意删边序列（含双删）后——compact 不改变活边可观测面，
    /// 且 edge_count == 活边数（守恒；此性质同时探针双删路径）
    #[test]
    fn remove_then_compact_conservation(
        edges in arb_edges(),
        removals in proptest::collection::vec(0u8..20, 0..10),
    ) {
        let mut g = build_sequential(&edges, true);
        let n = edges.len() as u64;
        let pick = |r: &u8| (*r as u64) % n.max(1);
        let removed: HashSet<u64> = removals.iter().map(|r| pick(r)).collect();

        for r in &removals {
            g.remove_edge(pick(r));
        }
        let after_remove = (snapshot_out(&g), snapshot_in(&g));
        g.compact();
        let after_compact = (snapshot_out(&g), snapshot_in(&g));
        prop_assert_eq!(after_remove, after_compact, "compact 不得改变活边可观测面");

        // 与模型对照：活边 = 输入序 id 未被删
        for vid in 0..=MAX_VID {
            let mut want: Vec<(u64, u64)> = edges
                .iter()
                .enumerate()
                .filter(|(i, (s, _, _))| *s as u64 == vid && !removed.contains(&(*i as u64)))
                .map(|(i, (_, d, _))| (*d as u64, i as u64))
                .collect();
            want.sort_unstable();
            let got: Vec<(u64, u64)> = {
                let mut row: Vec<(u64, u64)> = g
                    .out_neighbors_all(vid)
                    .iter()
                    .map(|t| (t.dst, t.edge_id))
                    .collect();
                row.sort_unstable();
                row
            };
            prop_assert_eq!(got, want, "活边集与模型不符");
        }

        let live = (0..n).filter(|id| !removed.contains(id)).count() as u64;
        prop_assert_eq!(g.edge_count(), live, "edge_count 守恒（含双删路径）");
    }

    /// B2：serialize → deserialize 全量往返（冻结/非冻结两态）
    #[test]
    fn serialize_deserialize_roundtrip(edges in arb_edges(), freeze in any::<bool>()) {
        let mut g = build_sequential(&edges, freeze);
        let before_out = snapshot_out(&g);
        let before_in = snapshot_in(&g);

        let bytes = g.serialize().unwrap();
        let back = GraphStore::deserialize(&bytes).unwrap();

        prop_assert_eq!(back.vertex_count(), g.vertex_count());
        prop_assert_eq!(back.edge_count(), g.edge_count());
        prop_assert_eq!(snapshot_out(&back), before_out, "出边表往返");
        prop_assert_eq!(snapshot_in(&back), before_in, "入边表往返");
        for vid in 0..=MAX_VID {
            prop_assert_eq!(back.vertex_label(vid), g.vertex_label(vid));
            prop_assert_eq!(back.rowid_by_vertex_id(vid), g.rowid_by_vertex_id(vid));
            prop_assert_eq!(back.vertex_id_by_rowid(vid), Some(vid));
        }
    }

    /// C1：1-hop Out 匹配 ≡ 邻接表暴力枚举（按边标签过滤，金标准对照）
    #[test]
    fn one_hop_pattern_equals_bruteforce(edges in arb_edges(), label_idx in 1u8..3) {
        let g = build_sequential(&edges, true);
        let el = edge_label(label_idx);

        let mut pat = GraphPattern::new();
        pat.nodes = vec![NodePattern::new("a"), NodePattern::new("b")];
        pat.edges = vec![EdgePattern {
            label: Some(el.to_string()),
            ..EdgePattern::one_hop("a", "b", EdgeDir::Out)
        }];
        pat.returns = vec!["a".to_string(), "b".to_string()];

        let mut got: Vec<(String, String)> = g
            .match_pattern(&pat)
            .into_iter()
            .map(|r| {
                (
                    r.get("a").unwrap_or_default().to_string(),
                    r.get("b").unwrap_or_default().to_string(),
                )
            })
            .collect();
        got.sort();

        let mut want: Vec<(String, String)> = Vec::new();
        for vid in 0..=MAX_VID {
            for t in g.out_neighbors_all(vid) {
                if g.edge_label(t.edge_id) == Some(el) {
                    want.push((vid_label(vid).to_string(), vid_label(t.dst).to_string()));
                }
            }
        }
        want.sort();
        prop_assert_eq!(got, want, "1-hop 匹配偏离暴力枚举");
    }

    /// C2：无边 pattern + where ≡ 标签集暴力过滤（批 18 修复的语义锚：
    /// WHERE 此前在无边形态被静默忽略）
    #[test]
    fn nodes_only_where_equals_bruteforce(edges in arb_edges(), threshold in 0i64..6) {
        let mut g = build_sequential(&edges, false);
        for vid in 0..=MAX_VID {
            g.set_vertex_property(vid, "score", ColumnValue::I64((vid % 5) as i64));
        }

        let mut pat = GraphPattern::new();
        pat.nodes = vec![NodePattern::new("a").with_label("L0")];
        pat.where_clause = Some(FilterExpr::Compare {
            var: "a".to_string(),
            prop: "score".to_string(),
            op: CompareOp::Gt,
            value: PropValue::Int(threshold),
        });
        pat.returns = vec!["a".to_string()];

        let mut got: Vec<String> = g
            .match_pattern(&pat)
            .into_iter()
            .filter_map(|r| r.get("a").map(str::to_string))
            .collect();
        got.sort();

        let mut want: Vec<&str> = (0..=MAX_VID)
            .filter(|v| vid_label(*v) == "L0" && ((*v as i64) % 5) > threshold)
            .map(|v| vid_label(v))
            .collect();
        want.sort();
        prop_assert_eq!(got, want, "无边 + WHERE 匹配偏离暴力过滤");
    }
}

fn triples(edges: &[(u8, u8, u8)]) -> Vec<(u64, u64, &'static str)> {
    edges
        .iter()
        .map(|&(s, d, l)| (s as u64, d as u64, edge_label(l)))
        .collect()
}
