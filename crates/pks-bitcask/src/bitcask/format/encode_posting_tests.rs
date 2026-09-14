//! format/encode.rs（基线 19%）+ field_index/posting.rs（基线 0%）补测

mod encode_tests {
    use crate::bitcask::format::encode::{
        encode_frame, encode_insert_payload, encode_namespace_payload, encode_remove_payload,
        encode_vlog_insert_payload,
    };

    #[test]
    fn encode_frame_roundtrip_len() {
        let mut buf = Vec::new();
        encode_frame(&mut buf, b"payload-data").unwrap();
        // 帧结构在 frame_reader 测试覆盖；此处验证长度 = header 8 + payload + crc 4
        assert_eq!(buf.len(), 8 + 12 + 4);
        // 空载荷也合法
        let mut empty = Vec::new();
        encode_frame(&mut empty, b"").unwrap();
        assert_eq!(empty.len(), 8 + 4);
    }

    #[test]
    fn encode_insert_payload_layout() {
        let payload =
            encode_insert_payload(7, b"k1", b"val", 12345, false).unwrap();
        assert_eq!(payload[0], 0x00); // TAG_INSERT（未加密）
        assert_eq!(u16::from_le_bytes([payload[1], payload[2]]), 7); // ns_id
        let key_len = u16::from_le_bytes([payload[3], payload[4]]) as usize;
        assert_eq!(key_len, 2);
        assert_eq!(&payload[5..7], b"k1");
        let val_len = u32::from_le_bytes(
            payload[7..7 + 4].try_into().unwrap(),
        ) as usize;
        assert_eq!(val_len, 3);
        assert_eq!(&payload[11..14], b"val");
        // 尾部 expires_at
        let exp = u64::from_le_bytes(payload[payload.len() - 8..].try_into().unwrap());
        assert_eq!(exp, 12345);
    }

    /// 加密标记置位（tag 最高位族）
    #[test]
    fn encode_insert_payload_encrypted_tag_differs() {
        let plain = encode_insert_payload(1, b"k", b"v", 0, false).unwrap();
        let enc = encode_insert_payload(1, b"k", b"v", 0, true).unwrap();
        assert_ne!(plain[0], enc[0], "加密标记应改变 tag");
    }

    /// key 超长 → ValidationError（不 panic）
    #[test]
    fn encode_insert_key_too_long_is_err() {
        let big = vec![b'k'; u16::MAX as usize + 1];
        assert!(encode_insert_payload(1, &big, b"v", 0, false).is_err());
    }

    #[test]
    fn encode_remove_payload_layout() {
        let payload = encode_remove_payload(3, b"kk").unwrap();
        assert_eq!(payload[0], 0x01); // TAG_REMOVE
        assert_eq!(u16::from_le_bytes([payload[1], payload[2]]), 3);
        let key_len = u16::from_le_bytes([payload[3], payload[4]]) as usize;
        assert_eq!(key_len, 2);
        assert_eq!(&payload[5..7], b"kk");
    }

    #[test]
    fn encode_vlog_insert_layout() {
        let payload = encode_vlog_insert_payload(2, b"k9", 1, 4096, 100, 777).unwrap();
        assert_eq!(payload[0], 0x03); // TAG_VLOG_INSERT
        assert_eq!(u16::from_le_bytes([payload[1], payload[2]]), 2);
        let key_len = u16::from_le_bytes([payload[3], payload[4]]) as usize;
        assert_eq!(key_len, 2);
        // vlog 三元组 + expires_at 全部编码
        assert_eq!(payload.len(), 5 + 2 + 2 + 4 + 4 + 8);
        let exp = u64::from_le_bytes(payload[payload.len() - 8..].try_into().unwrap());
        assert_eq!(exp, 777);
    }

    #[test]
    fn encode_namespace_payload_layout() {
        // 无 indexed_fields：meta_len = 0
        let p1 = encode_namespace_payload(1, b"ns1", &[]).unwrap();
        assert_eq!(p1[0], 0x02); // TAG_NAMESPACE
        // 有 indexed_fields：meta_len > 0
        let p2 = encode_namespace_payload(1, b"ns2", &vec!["a".to_string()]).unwrap();
        assert!(p2.len() > p1.len());
    }
}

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
        // 删空后 values 清
        p.remove("k", 2);
        assert!(p.query_eq("k").is_empty());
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
