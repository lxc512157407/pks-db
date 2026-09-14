//! wal/group_commit_io.rs 补测（0%→主路径）
//! is_checkpoint_signal 判定 + write_record 拒绝条件（超长表名/超限 payload）
//! + WalReader 往返读回（write_record 与 reader 的帧布局对称性）

mod group_commit_io_tests {
    use crate::wal::GroupCommitWal;
    use crate::wal::reader::WalReader;
    use pks_common::wal::{TxnId, WalEntry, WalLsn, WalOpType};

    fn entry(table: &str, data: &[u8]) -> WalEntry {
        WalEntry::new(
            WalLsn::new(1),
            TxnId::new(0),
            WalLsn::new(0),
            WalOpType::Insert,
            table.to_string(),
            42,
            data.to_vec(),
        )
    }

    /// checkpoint 信号：op=Checkpoint 且 data/table 均空
    #[test]
    fn checkpoint_signal_detection() {
        let ckpt = WalEntry::new(
            WalLsn::new(9),
            TxnId::new(0),
            WalLsn::new(0),
            WalOpType::Checkpoint,
            String::new(),
            0,
            vec![],
        );
        assert!(GroupCommitWal::is_checkpoint_signal(&ckpt));

        // 非空 table 的 checkpoint 不是信号
        let mut fake = ckpt.clone();
        fake.table = "t".into();
        assert!(!GroupCommitWal::is_checkpoint_signal(&fake));

        // 普通 insert 不是
        assert!(!GroupCommitWal::is_checkpoint_signal(&entry("t", b"x")));
    }

    /// write_record 正常写入 + WalReader 读回对称（帧布局一致性）
    #[test]
    fn write_then_read_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rt.wal");
        let file = std::fs::File::create(&path).unwrap();
        let mut writer = std::io::BufWriter::new(file);

        let e = entry("orders", b"payload-bytes");
        let ok = GroupCommitWal::write_record(&mut writer, &e);
        assert!(ok, "合法 entry 应写入成功");
        use std::io::Write;
        writer.flush().unwrap();
        drop(writer);

        let mut reader = WalReader::open(&path).unwrap();
        let read = reader.next().expect("应有 1 条").expect("解析应成功");
        assert_eq!(read.table, "orders");
        assert_eq!(read.key, 42);
        assert_eq!(read.data, b"payload-bytes");
        assert!(reader.next().is_none(), "只写了 1 条");
    }

    /// write_record 拒绝超长表名（> u16::MAX，STORAGE-003 防截断）
    #[test]
    fn write_record_rejects_overlong_table() {
        let dir = tempfile::tempdir().unwrap();
        let file = std::fs::File::create(dir.path().join("x.wal")).unwrap();
        let mut writer = std::io::BufWriter::new(file);

        let long_table = "T".repeat(70_000);
        let e = entry(&long_table, b"d");
        let ok = GroupCommitWal::write_record(&mut writer, &e);
        assert!(!ok, "超长表名应拒绝写入");
    }

    /// write_record 拒绝超限 payload（256MB 上限，CR-#8 DOS 防线）
    #[test]
    fn write_record_rejects_oversized_payload() {
        let dir = tempfile::tempdir().unwrap();
        let file = std::fs::File::create(dir.path().join("y.wal")).unwrap();
        let mut writer = std::io::BufWriter::new(file);

        // 257MB 分配太大——用 256MB+1 的边界检查低层常量逻辑时跳过实际分配，
        // 此处改为验证常量行为：构造 data.len() 超限的 entry（分配 256MB+1 在测试环境可承受）
        // 注意：256MB 分配约 0.25GB，测试机内存充足
        let big = vec![0u8; 256 * 1024 * 1024 + 1];
        let e = entry("t", &big);
        let ok = GroupCommitWal::write_record(&mut writer, &e);
        assert!(!ok, "超过 256MB 的 payload 应拒绝");
    }
}
