/// 帧相关测试
///
/// 覆盖多帧读取、CRC 校验、截断帧、偏移跟踪、
/// 压力测试、混合记录类型帧、零长度 payload 帧等场景。
use pks_db::storage::bitcask::format::{FRAME_HEADER_SIZE, TAG_ENCRYPTED_BIT, TAG_INSERT, TAG_DELETE, TAG_UPDATE, TAG_REMOVE, TAG_VLOG_INSERT, TAG_NAMESPACE, MAGIC, PAYLOAD_OFFSET};
use pks_db::storage::bitcask::format::constants::*;
use pks_db::storage::bitcask::format::{
    decode_record, encode_frame, encode_insert_payload, encode_namespace_payload,
    encode_remove_payload, encode_vlog_insert_payload, read_frame, Record,
};

#[test]
fn test_multiple_frames_roundtrip() {
    let mut buf = Vec::new();
    let payload1 = encode_insert_payload(1, b"k1", b"v1", 100, false).unwrap();
    let payload2 = encode_remove_payload(2, b"k2").unwrap();
    let payload3 = encode_namespace_payload(3, b"ns3", &[]).unwrap();
    encode_frame(&mut buf, &payload1);
    encode_frame(&mut buf, &payload2);
    encode_frame(&mut buf, &payload3);

    let mut offset = 0u64;
    let mut cursor = std::io::Cursor::new(&buf);

    let (dec1, off1) = read_frame(&mut cursor, &mut offset).unwrap().unwrap();
    assert_eq!(off1, FRAME_HEADER_SIZE as u64);
    assert_eq!(dec1, payload1);

    let expected_off2 =
        (FRAME_HEADER_SIZE + payload1.len() + FRAME_CRC_SIZE + FRAME_HEADER_SIZE) as u64;
    let (dec2, off2) = read_frame(&mut cursor, &mut offset).unwrap().unwrap();
    assert_eq!(off2, expected_off2);
    assert_eq!(dec2, payload2);

    let expected_off3 =
        expected_off2 + payload2.len() as u64 + FRAME_CRC_SIZE as u64 + FRAME_HEADER_SIZE as u64;
    let (dec3, off3) = read_frame(&mut cursor, &mut offset).unwrap().unwrap();
    assert_eq!(off3, expected_off3);
    assert_eq!(dec3, payload3);

    assert!(read_frame(&mut cursor, &mut offset).unwrap().is_none());
}

#[test]
fn test_crc_corruption_detected() {
    let payload = encode_insert_payload(1, b"key", b"val", 0, false).unwrap();
    let mut buf = Vec::new();
    encode_frame(&mut buf, &payload);

    let payload_start = FRAME_HEADER_SIZE;
    buf[payload_start] ^= 0xFF;

    let mut offset = 0u64;
    let mut cursor = std::io::Cursor::new(&buf);
    let result = read_frame(&mut cursor, &mut offset);
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert!(err.to_string().contains("crc mismatch"));
}

#[test]
fn test_truncated_frame_returns_eof() {
    let payload = encode_insert_payload(1, b"key", b"val", 0, false).unwrap();
    let mut buf = Vec::new();
    encode_frame(&mut buf, &payload);
    buf.truncate(FRAME_HEADER_SIZE + 2);

    let mut offset = 0u64;
    let mut cursor = std::io::Cursor::new(&buf);
    let result = read_frame(&mut cursor, &mut offset);
    assert!(result.is_err());
    assert_eq!(
        result.unwrap_err().kind(),
        std::io::ErrorKind::UnexpectedEof
    );
}

#[test]
fn test_frame_offset_tracking() {
    let mut buf = Vec::new();
    let p1 = encode_insert_payload(1, b"a", b"b", 0, false).unwrap();
    let p2 = encode_remove_payload(2, b"c").unwrap();
    encode_frame(&mut buf, &p1);
    encode_frame(&mut buf, &p2);

    let mut file_offset = 0u64;
    let mut cursor = std::io::Cursor::new(&buf);

    let (_, payload_off1) = read_frame(&mut cursor, &mut file_offset).unwrap().unwrap();
    let frame1_size = FRAME_HEADER_SIZE + p1.len() + FRAME_CRC_SIZE;
    assert_eq!(payload_off1, FRAME_HEADER_SIZE as u64);
    assert_eq!(file_offset, frame1_size as u64);

    let (_, payload_off2) = read_frame(&mut cursor, &mut file_offset).unwrap().unwrap();
    let frame2_size = FRAME_HEADER_SIZE + p2.len() + FRAME_CRC_SIZE;
    assert_eq!(payload_off2, frame1_size as u64 + FRAME_HEADER_SIZE as u64);
    assert_eq!(file_offset, (frame1_size + frame2_size) as u64);
}

#[test]
fn test_roundtrip_stress_many_records() {
    let mut buf = Vec::new();
    for i in 0u16..1000 {
        let key = format!("stress_key_{}", i);
        let value = format!("value_{}", i);
        let payload =
            encode_insert_payload(i, key.as_bytes(), value.as_bytes(), i as u64, i % 2 == 0)
                .unwrap();
        encode_frame(&mut buf, &payload);
    }

    let mut offset = 0u64;
    let mut cursor = std::io::Cursor::new(&buf);
    for i in 0u16..1000 {
        let (dec_payload, _) = read_frame(&mut cursor, &mut offset).unwrap().unwrap();
        let record = decode_record(&dec_payload).unwrap();
        match record {
            Record::Insert {
                ns_id,
                key,
                value,
                expires_at,
                encrypted,
            } => {
                assert_eq!(ns_id, i);
                assert_eq!(key, format!("stress_key_{}", i).as_bytes());
                assert_eq!(value, format!("value_{}", i).as_bytes());
                assert_eq!(expires_at, i as u64);
                assert_eq!(encrypted, i % 2 == 0);
            }
            _ => panic!("expected Insert at index {}", i),
        }
    }
    assert!(read_frame(&mut cursor, &mut offset).unwrap().is_none());
}

#[test]
fn test_mixed_record_types_frame_roundtrip() {
    let mut buf = Vec::new();

    let p_insert = encode_insert_payload(1, b"k1", b"v1", 10, false).unwrap();
    let p_remove = encode_remove_payload(2, b"k2").unwrap();
    let p_ns = encode_namespace_payload(3, b"ns3", &["idx".to_string()]).unwrap();
    let p_vlog = encode_vlog_insert_payload(4, b"k4", 1, 100, 200, 300).unwrap();

    encode_frame(&mut buf, &p_insert);
    encode_frame(&mut buf, &p_remove);
    encode_frame(&mut buf, &p_ns);
    encode_frame(&mut buf, &p_vlog);

    let mut offset = 0u64;
    let mut cursor = std::io::Cursor::new(&buf);

    let (dec, _) = read_frame(&mut cursor, &mut offset).unwrap().unwrap();
    assert!(matches!(
        decode_record(&dec).unwrap(),
        Record::Insert { ns_id: 1, .. }
    ));

    let (dec, _) = read_frame(&mut cursor, &mut offset).unwrap().unwrap();
    assert!(matches!(
        decode_record(&dec).unwrap(),
        Record::Remove { ns_id: 2, .. }
    ));

    let (dec, _) = read_frame(&mut cursor, &mut offset).unwrap().unwrap();
    assert!(matches!(
        decode_record(&dec).unwrap(),
        Record::Namespace { ns_id: 3, .. }
    ));

    let (dec, _) = read_frame(&mut cursor, &mut offset).unwrap().unwrap();
    assert!(matches!(
        decode_record(&dec).unwrap(),
        Record::VLogInsert { ns_id: 4, .. }
    ));

    assert!(read_frame(&mut cursor, &mut offset).unwrap().is_none());
}

#[test]
fn test_frame_with_zero_length_payload() {
    let mut buf = Vec::new();
    encode_frame(&mut buf, &[]);

    let mut offset = 0u64;
    let mut cursor = std::io::Cursor::new(&buf);
    let (dec, _) = read_frame(&mut cursor, &mut offset).unwrap().unwrap();
    assert!(dec.is_empty());

    let result = decode_record(&dec);
    assert!(result.is_err());
    assert!(result.unwrap_err().to_string().contains("empty payload"));
}

#[test]
fn test_frame_header_and_crc_constants() {
    assert_eq!(FRAME_HEADER_SIZE, 8);
    assert_eq!(FRAME_CRC_SIZE, 4);
    assert_eq!(FRAME_OVERHEAD, 12);
    assert_eq!(PAYLOAD_OFFSET, 8);
    assert_eq!(MAGIC, 0x504B5301);
    assert_eq!(TAG_INSERT, 0x00);
    assert_eq!(TAG_REMOVE, 0x01);
    assert_eq!(TAG_NAMESPACE, 0x02);
    assert_eq!(TAG_VLOG_INSERT, 0x03);
    assert_eq!(TAG_ENCRYPTED_BIT, 0x80);
    assert_eq!(FORMAT_BINCODE, 0x01);
    assert_eq!(FORMAT_V2, 0x02);
}
