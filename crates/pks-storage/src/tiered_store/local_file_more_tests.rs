//! tiered_store/backends/local_file.rs 补测：sanitize/list_blocks/from_data_dir/lsn_for

mod local_file_more_tests {
    use crate::tiered_store::backends::local_file::LocalFileBlockPersistence;
    use crate::tiered_store::persistence::BlockPersistence;
    use pks_common::column_value::ColumnValue;
    use crate::tiered_store::WarmBlock;

    fn warm(idx: usize) -> WarmBlock {
        WarmBlock {
            block_idx: idx,
            compressed_columns: vec![],
            raw_columns: vec![Some(vec![ColumnValue::I64(idx as i64)])],
            keys: vec![idx as i64],
            deleted: vec![false],
            row_count: 1,
            compressed_size: 0,
            original_size: 0,
            last_access: None,
        }
    }

    /// 表名净化：特殊字符 → 下划线（路径遍历防护）
    #[test]
    fn sanitize_table_names() {
        // 经 write_block 间接验证 sanitize：路径分隔符/点被替换
        let dir = tempfile::tempdir().unwrap();
        let p = LocalFileBlockPersistence::new(dir.path()).unwrap();
        // 写入带路径分隔符的表名——不 panic 且成功（sanitize 兜底）
        p.write_block("../evil", 0, &warm(0)).expect("恶意表名被 sanitize");
        // 读回一致（handle 定位仍有效）
        let h = p.list_blocks("../evil").unwrap();
        assert_eq!(h.len(), 1);
    }

    /// list_blocks：多表隔离 + 删除后消失
    #[test]
    fn list_and_delete_lifecycle() {
        let dir = tempfile::tempdir().unwrap();
        let p = LocalFileBlockPersistence::new(dir.path()).unwrap();
        p.write_block("a", 0, &warm(0)).unwrap();
        p.write_block("a", 1, &warm(1)).unwrap();
        p.write_block("b", 0, &warm(0)).unwrap();

        let la = p.list_blocks("a").unwrap();
        assert_eq!(la.len(), 2, "表 a 两块");
        let lb = p.list_blocks("b").unwrap();
        assert_eq!(lb.len(), 1);
        assert!(p.list_blocks("ghost").unwrap().is_empty());

        let handle = la[0].1.clone();
        p.delete_block("a", 0, &handle).unwrap();
        assert_eq!(p.list_blocks("a").unwrap().len(), 1, "删后剩 1");
    }

    /// lsn_for 默认 None（LocalFile 非 WAL 语义）
    #[test]
    fn lsn_for_default_none() {
        let dir = tempfile::tempdir().unwrap();
        let p = LocalFileBlockPersistence::new(dir.path()).unwrap();
        assert!(p.lsn_for("t", 0).is_none());
    }

    /// from_data_dir：空路径 None；正常路径 Some（cold 目录自动创建）
    #[test]
    fn from_data_dir_optional() {
        assert!(LocalFileBlockPersistence::from_data_dir(std::path::Path::new("")).is_none());
        let tmp = tempfile::tempdir().unwrap();
        assert!(LocalFileBlockPersistence::from_data_dir(tmp.path()).is_some());
    }
}
