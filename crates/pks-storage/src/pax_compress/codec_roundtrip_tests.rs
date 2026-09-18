//! pax_compress/codec.rs 补测（21%→）：serialize/deserialize 列往返 + 类型档案

mod compress_codec_tests {
    use crate::columnar_store::types::ColumnValue;
    use crate::pax_compress::codec::{deserialize_column, serialize_column};
    use crate::columnar_store::block::ColumnBlock;

    fn roundtrip(vals: Vec<ColumnValue>) {
        let col = ColumnBlock::from_values(vals.clone());
        let bytes = serialize_column(&col);
        assert!(!bytes.is_empty());
        let back = deserialize_column(&bytes).unwrap();
        // 数量一致 + 逐值相等（Null 保留）
        assert_eq!(back.len(), vals.len());
        for (a, b) in vals.iter().zip(back.iter()) {
            let same = match (a, b) {
                (ColumnValue::Null, ColumnValue::Null) => true,
                _ => a == b,
            };
            assert!(same, "{:?} != {:?}", a, b);
        }
    }

    #[test]
    fn i64_roundtrip() {
        roundtrip((0..100).map(|i| ColumnValue::I64(i * 3 - 50)).collect());
    }

    #[test]
    fn f64_roundtrip() {
        roundtrip(
            vec![
                ColumnValue::F64(0.0),
                ColumnValue::F64(-1.5),
                ColumnValue::F64(3.14159),
                ColumnValue::F64(1e300),
                ColumnValue::F64(-1e-300),
            ],
        );
    }

    #[test]
    fn str_roundtrip() {
        roundtrip(
            vec![
                ColumnValue::Str("".into()),
                ColumnValue::Str("ascii".into()),
                ColumnValue::Str("中文内容".into()),
                ColumnValue::Str("emoji 🎉".into()),
            ],
        );
    }

    #[test]
    fn null_preserved() {
        roundtrip(vec![
            ColumnValue::I64(1),
            ColumnValue::Null,
            ColumnValue::Null,
            ColumnValue::I64(4),
        ]);
    }

    /// 同类型不同宽度各自往返（from_values 禁止异质列——分列验证）
    #[test]
    fn bool_and_int_widths() {
        roundtrip(vec![ColumnValue::Bool(true), ColumnValue::Bool(false)]);
        roundtrip(vec![ColumnValue::I32(-7), ColumnValue::I32(i32::MIN)]);
        roundtrip(vec![ColumnValue::U64(u64::MAX), ColumnValue::U64(0)]);
        roundtrip(vec![ColumnValue::I16(300), ColumnValue::I16(-2)]);
        roundtrip(vec![ColumnValue::I8(-3), ColumnValue::I8(7)]);
    }

    #[test]
    fn empty_column() {
        let col = ColumnBlock::from_values(vec![]);
        let bytes = serialize_column(&col);
        let back = deserialize_column(&bytes).unwrap();
        assert!(back.is_empty());
    }

    /// 截断数据报错（不 panic）
    #[test]
    fn truncated_err() {
        let col = ColumnBlock::from_values(vec![ColumnValue::I64(1), ColumnValue::Str("xx".into())]);
        let bytes = serialize_column(&col);
        // 从中间截断——deserialize 应 Err 或安全返回
        if bytes.len() > 2 {
            let _ = deserialize_column(&bytes[..bytes.len() - 1]);
        }
    }

    // ─── 深靶补测（mutation 前置）：脏 tag/字节语义/变长边界 ───

    /// 未知 tag → InvalidData（枚举外值域拒绝，不静默吞）。
    #[test]
    fn unknown_tag_invalid_data() {
        let err = deserialize_column(&[0xFC]).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("Unknown column value tag"));
    }

    /// Bool 解码非零字节 → true（0/1 域外容错口径）。
    #[test]
    fn bool_nonzero_byte_true() {
        let back = deserialize_column(&[0x04, 0x07]).unwrap();
        assert_eq!(back, vec![ColumnValue::Bool(true)]);
        let back = deserialize_column(&[0x04, 0x00]).unwrap();
        assert_eq!(back, vec![ColumnValue::Bool(false)]);
    }

    /// Str 体非法 UTF-8：lossy 转换不 panic（替换符），变长段长度守恒。
    #[test]
    fn lossy_utf8_str_no_panic() {
        let bytes = [0x03, 0x02, 0x00, 0x00, 0x00, 0xFF, 0xFE];
        let back = deserialize_column(&bytes).unwrap();
        assert_eq!(back.len(), 1);
        match &back[0] {
            ColumnValue::Str(s) => assert_eq!(s.chars().count(), 2, "两字节各替换一符"),
            other => panic!("{other:?}"),
        }
    }

    /// 变长段只有长度头、payload 全缺 → UnexpectedEof（长度声明越界）。
    #[test]
    fn varchar_len_without_payload_eof() {
        let err = deserialize_column(&[0x03, 0x05, 0x00, 0x00, 0x00]).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
    }

    /// 长度头本身不完整 → UnexpectedEof。
    #[test]
    fn varchar_len_header_truncated_eof() {
        let err = deserialize_column(&[0x03, 0x01, 0x00]).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
    }

    /// 空串/空 Bytes：零长 payload 合法。
    #[test]
    fn zero_len_varchar_ok() {
        let back = deserialize_column(&[0x03, 0, 0, 0, 0, 0x11, 0, 0, 0, 0]).unwrap();
        assert_eq!(back[0], ColumnValue::Str(String::new()));
        assert_eq!(back[1], ColumnValue::Bytes(Vec::new()));
    }

    /// Point 值体半截（只 1 个 f64）→ UnexpectedEof（定长序列第二段越界）。
    #[test]
    fn point_second_coord_truncated_eof() {
        let err = deserialize_column(&[0x18, 0, 0, 0, 0, 0, 0, 0, 0]).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
    }

    /// serialize_column_values 助手（mod.rs）：&[ColumnValue] 直入字节域，
    /// 单类型族往返逐值相等（与 serialize_column 同构验证）。
    #[test]
    fn serialize_column_values_helper_roundtrip() {
        let vals: Vec<ColumnValue> = (0..50).map(|i| ColumnValue::I64(i * 7 - 3)).collect();
        let bytes = crate::pax_compress::serialize_column_values(&vals);
        let back = deserialize_column(&bytes).unwrap();
        assert_eq!(back, vals);
        // 空切片 → 空字节 → 空列
        let bytes = crate::pax_compress::serialize_column_values(&[]);
        assert!(deserialize_column(&bytes).unwrap().is_empty());
    }

    /// Xml/Wkb 专属 tag（0x1A/0x1B）序列化臂：from_values 会把 Xml/Wkb 归一化为
    /// Str/Bytes，唯一可达路径 = push 未 finalize（pending 保留原变体）。
    /// 逐值往返：Xml→Str、Wkb→Bytes（读侧归一化契约）。
    #[test]
    fn xml_wkb_dedicated_tags_via_pending() {
        use crate::columnar_store::ColumnBlock;
        let mut col = ColumnBlock::new();
        col.push(ColumnValue::Xml("<a><b/></a>".into()));
        col.push(ColumnValue::Wkb(vec![0x01, 0x01, 0x00, 0x00, 0x00]));
        assert_eq!(col.row_count, 2);
        let bytes = serialize_column(&col);
        // tag 序列：0x1A(Xml) + len + body + 0x1B(Wkb) + len + body
        assert!(bytes.contains(&0x1A), "Xml 专属 tag 必须落盘");
        assert!(bytes.contains(&0x1B), "Wkb 专属 tag 必须落盘");
        let back = deserialize_column(&bytes).unwrap();
        assert_eq!(back.len(), 2);
        assert_eq!(back[0], ColumnValue::Xml("<a><b/></a>".into()), "Xml 专属 tag 保变体往返");
        assert_eq!(
            back[1],
            ColumnValue::Wkb(vec![0x01, 0x01, 0x00, 0x00, 0x00]),
            "Wkb 专属 tag 保变体往返"
        );
    }
}
