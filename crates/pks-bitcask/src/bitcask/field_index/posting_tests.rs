mod posting_tests {
    use crate::bitcask::field_index::FieldPostingIndex;

    #[test]
    fn insert_query_eq() {
        let mut p = FieldPostingIndex::default();
        p.insert("alice", 1);
        p.insert("alice", 2);
        p.insert("bob", 3);

        let hits = p.query_eq("alice");
        assert_eq!(hits.len(), 2);
        assert!(hits.contains(&1) && hits.contains(&2));
        assert!(p.query_eq("carol").is_empty());
    }

    #[test]
    fn remove_drops_record_ptr() {
        let mut p = FieldPostingIndex::default();
        p.insert("k", 1);
        p.insert("k", 2);
        p.remove("k", 1);
        assert_eq!(p.query_eq("k"), [2].into_iter().collect());
        p.remove("k", 2);
        assert!(p.query_eq("k").is_empty());
        // remove 不存在的键无副作用
        p.remove("ghost", 9);
    }

    #[test]
    fn len_values_clear() {
        let mut p = FieldPostingIndex::default();
        assert!(p.is_empty());
        assert_eq!(p.len(), 0);
        p.insert("a", 1);
        p.insert("b", 2);
        assert_eq!(p.len(), 2);
        assert_eq!(p.values().len(), 2);
        p.clear();
        assert!(p.is_empty());
    }
}
