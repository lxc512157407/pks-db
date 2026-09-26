//! plan41 批 17：graph_store/types.rs 首覆盖——CSR 冻结/delta 语义、
    //! 墓碑软删、标签倒排、rowid 映射、属性存取、stats。

    use super::*;

    #[test]
    fn build_from_edges_creates_frozen_csr() {
        let store = GraphStore::build_from_edges(&[(0, 1, "knows"), (1, 2, "knows")]);
        assert!(store.is_frozen(), "批量构建后自动 freeze");
        assert_eq!(store.vertex_count(), 3);
        assert_eq!(store.edge_count(), 2);
        assert_eq!(store.out_degree(0), 1);
        assert_eq!(store.out_degree(1), 1);
        assert_eq!(store.in_degree(2), 1);
        assert_eq!(store.in_degree(0), 0);
    }

    #[test]
    fn build_from_empty_edges_no_phantom_vertex() {
        // BATCH4-🔴-4 修复锚：空边列表不得创建幻影顶点 0
        let store = GraphStore::build_from_edges(&[]);
        assert_eq!(store.vertex_count(), 0);
        assert_eq!(store.edge_count(), 0);
    }

    #[test]
    fn add_vertex_dedups_by_rowid_and_updates_label() {
        let mut store = GraphStore::new();
        let v1 = store.add_vertex(100, "person");
        let v1_again = store.add_vertex(100, "person");
        assert_eq!(v1, v1_again, "同 rowid 幂等返回同一 vid");
        assert_eq!(store.vertex_count(), 1);

        // 换标签：旧标签倒排清除、新标签登记
        store.add_vertex(100, "company");
        assert_eq!(store.find_vertices_by_label("person").len(), 0, "旧标签倒排清除");
        assert_eq!(store.find_vertices_by_label("company"), &[v1]);
        assert_eq!(store.vertex_label(v1), Some("company"));
    }

    #[test]
    fn add_vertex_empty_label_not_indexed() {
        let mut store = GraphStore::new();
        let v = store.add_vertex(1, "");
        assert_eq!(store.vertex_label(v), None, "空标签存为 None");
        assert!(store.find_vertices_by_label("").is_empty(), "空标签不进倒排");
    }

    #[test]
    fn delta_insert_after_freeze_visible_via_all() {
        let mut store = GraphStore::build_from_edges(&[(0, 1, "a")]);
        // freeze 后插入走 delta 区：neighbors_slice 不含，neighbors_vec 含
        store.add_edge(0, 2, "b");
        assert_eq!(store.out_neighbors(0).len(), 1, "CSR 切片不含 delta 新边");
        assert_eq!(store.out_neighbors_all(0).len(), 2, "全量邻居含 delta 新边");

        // compact 合并 delta 回 CSR
        store.compact();
        assert_eq!(store.out_neighbors(0).len(), 2, "compact 后 CSR 切片可见");
        assert_eq!(store.stats().delta_out_count, 0, "delta 区清空");
    }

    #[test]
    fn remove_edge_tombstone_until_compact() {
        let mut store = GraphStore::build_from_edges(&[(0, 1, "a"), (0, 2, "b")]);
        assert_eq!(store.edge_count(), 2);

        store.remove_edge(0);
        assert_eq!(store.edge_count(), 1, "墓碑软删立即减计数");
        assert_eq!(store.out_neighbors_all(0).len(), 1, "全量邻居排除墓碑");
        // 入边侧同样排除
        assert_eq!(store.in_neighbors_all(1).len(), 0);
        assert_eq!(store.in_neighbors_all(2).len(), 1);
    }

    #[test]
    fn edge_metadata_endpoints_and_labels() {
        let mut store = GraphStore::new();
        let e0 = store.add_edge(0, 1, "knows");
        let e1 = store.add_edge(1, 2, ""); // 空标签

        assert_eq!(store.edge_endpoints(e0), Some((0, 1)));
        assert_eq!(store.edge_endpoints(e1), Some((1, 2)));
        assert_eq!(store.edge_label(e0), Some("knows"));
        assert_eq!(store.edge_label(e1), None, "空标签存 None");
        assert_eq!(store.edge_endpoints(999), None, "越界 EdgeId → None");
    }

    #[test]
    fn rowid_vertex_id_bidirectional_mapping() {
        let mut store = GraphStore::new();
        let v = store.add_vertex(42, "n");
        assert_eq!(store.vertex_id_by_rowid(42), Some(v));
        assert_eq!(store.rowid_by_vertex_id(v), Some(42));
        assert_eq!(store.vertex_id_by_rowid(999), None);
        assert_eq!(store.rowid_by_vertex_id(999), None);
    }

    #[test]
    fn vertex_property_set_get_overwrite() {
        let mut store = GraphStore::new();
        let v = store.add_vertex(1, "n");
        assert!(store.vertex_property(v, "age").is_none());

        store.set_vertex_property(v, "age", ColumnValue::I64(30));
        assert_eq!(store.vertex_property(v, "age"), Some(&ColumnValue::I64(30)));

        // 覆盖写
        store.set_vertex_property(v, "age", ColumnValue::I64(31));
        assert_eq!(store.vertex_property(v, "age"), Some(&ColumnValue::I64(31)));
        assert!(store.is_dirty(), "属性写置 dirty");
    }

    #[test]
    fn neighbors_by_direction_semantics() {
        let store = GraphStore::build_from_edges(&[(0, 1, "a"), (2, 0, "b")]);
        // 0 的出边: →1；入边: ←2
        assert_eq!(store.neighbors_all(0, EdgeDir::Out).len(), 1);
        assert_eq!(store.neighbors_all(0, EdgeDir::In).len(), 1);
        assert_eq!(store.neighbors_all(0, EdgeDir::Both).len(), 2);
    }

    #[test]
    fn edge_dir_from_arrow_matrix() {
        assert_eq!(EdgeDir::from_arrow(false, true), EdgeDir::Out);  // ->
        assert_eq!(EdgeDir::from_arrow(true, false), EdgeDir::In);   // <-
        assert_eq!(EdgeDir::from_arrow(true, true), EdgeDir::Both);  // <->
        assert_eq!(EdgeDir::from_arrow(false, false), EdgeDir::Both); // -
    }

    #[test]
    fn dirty_flag_lifecycle() {
        let mut store = GraphStore::new();
        assert!(!store.is_dirty(), "新建不脏");
        store.add_vertex(1, "n");
        assert!(store.is_dirty(), "增删改置脏");
    }

    #[test]
    fn stats_reports_counts_and_state() {
        let mut store = GraphStore::build_from_edges(&[(0, 1, "a")]);
        let s = store.stats();
        assert_eq!(s.vertex_count, 2);
        assert_eq!(s.edge_count, 1);
        assert!(s.frozen);
        assert_eq!(s.delta_out_count, 0);

        store.add_edge(1, 2, "b"); // delta 区
        let s = store.stats();
        assert_eq!(s.edge_count, 2);
        assert_eq!(s.delta_out_count, 1, "delta 出边计数可见");
    }

    #[test]
    fn add_edge_auto_creates_missing_vertices() {
        let mut store = GraphStore::new();
        store.add_edge(0, 5, "x"); // 顶点 0..=5 自动补齐
        assert_eq!(store.vertex_count(), 6);
        // 自动补齐的顶点 rowid = vid（默认等同）
        assert_eq!(store.rowid_by_vertex_id(5), Some(5));
    }
