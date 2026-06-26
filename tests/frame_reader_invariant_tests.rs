//! Bitcask 帧流式读取模块 proptest 不变量测试
//!
//! 验证 read_frame 在任意合法/边界输入下的不变量（铁律 16/17）：
//! - 往返不变量：encode_frame 后 read_frame 必须恢复原始 payload
//! - 偏移守恒：读取后 file_offset == 初始偏移 + 帧总字节数
//! - offset 字段语义：返回的 offset == 初始偏移 + FRAME_HEADER_SIZE
//! - 多帧序列守恒：连续 N 帧后 offset 累加 == 所有帧字节数之和
//! - EOF 闭合性：读完全部帧后下一次必返回 None
//! - 截断鲁棒性：header 区任意截断点必返回 Ok(None)，绝不 panic

use pks_db::storage::bitcask::format::{FRAME_HEADER_SIZE, encode_frame, read_frame};
use proptest::prelude::*;
use std::io::Cursor;

proptest! {
    /// 任意 payload 经 encode→read 往返后必须恢复原值，且 offset 指向 payload 起始
    #[test]
    fn read_frame_roundtrip_preserves_payload_and_offset(
        payload in any::<Vec<u8>>()
    ) {
        // Arrange — 编码任意 payload 为帧
        let mut frame = Vec::new();
        encode_frame(&mut frame, &payload).expect("encode_frame 不应对任意 payload 失败");
        let mut reader = Cursor::new(frame);
        let mut file_offset = 0u64;

        // Act — 读回帧
        let result = read_frame(&mut reader, &mut file_offset)
            .expect("有效帧的 read_frame 必须成功");

        // Assert — 往返不变量 + offset 语义
        let (got, offset) = result.expect("有效帧必须返回 Some");
        prop_assert_eq!(got, payload, "往返后 payload 必须与原始一致");
        prop_assert_eq!(offset, FRAME_HEADER_SIZE as u64, "offset 必须等于 FRAME_HEADER_SIZE");
    }

    /// 帧总长度守恒：read_frame 后 file_offset == 帧字节数
    #[test]
    fn read_frame_offset_equals_total_frame_bytes(
        payload in any::<Vec<u8>>()
    ) {
        // Arrange
        let mut frame = Vec::new();
        encode_frame(&mut frame, &payload).expect("encode_frame 失败");
        let frame_len = frame.len() as u64;
        let mut reader = Cursor::new(frame);
        let mut file_offset = 0u64;

        // Act
        let _ = read_frame(&mut reader, &mut file_offset);

        // Assert — file_offset 精确等于帧总长度（header + payload + crc）
        prop_assert_eq!(file_offset, frame_len, "file_offset 必须精确等于帧总字节数");
    }

    /// 非零初始偏移守恒：read_frame 后 file_offset == 初始偏移 + 帧字节数
    #[test]
    fn read_frame_nonzero_initial_offset_conserved(
        payload in any::<Vec<u8>>(),
        initial in 0u64..100_000,
    ) {
        // Arrange
        let mut frame = Vec::new();
        encode_frame(&mut frame, &payload).expect("encode_frame 失败");
        let frame_len = frame.len() as u64;
        let mut reader = Cursor::new(frame);
        let mut file_offset = initial;

        // Act
        let result = read_frame(&mut reader, &mut file_offset);

        // Assert — 偏移累加守恒，且返回的 offset 同步偏移
        let (got, offset) = result.expect("有效帧读取成功").expect("有效帧返回 Some");
        prop_assert_eq!(got, payload, "payload 往返一致");
        prop_assert_eq!(offset, initial + FRAME_HEADER_SIZE as u64, "offset 必须是初始偏移 + header");
        prop_assert_eq!(file_offset, initial + frame_len, "file_offset 必须是初始偏移 + 帧长度");
    }

    /// 多帧序列守恒：连续读取 N 帧后，file_offset == N 帧总字节数，且每帧 payload 按序恢复
    #[test]
    fn read_frame_multiple_frames_offset_accumulates(
        payloads in proptest::collection::vec(any::<Vec<u8>>(), 1..20)
    ) {
        // Arrange — 拼接 N 个帧
        let mut stream = Vec::new();
        for p in &payloads {
            encode_frame(&mut stream, p).expect("encode_frame 失败");
        }
        let total_len = stream.len() as u64;
        let mut reader = Cursor::new(stream);
        let mut file_offset = 0u64;

        // Act + Assert — 依次读取每帧并校验 payload
        for (i, expected) in payloads.iter().enumerate() {
            let (got, _) = read_frame(&mut reader, &mut file_offset)
                .expect("每帧读取应成功")
                .expect("每帧应返回 Some");
            prop_assert_eq!(&got, expected, "第 {} 帧 payload 必须一致", i);
        }
        // 全部读完后 file_offset 必须等于流总长度
        prop_assert_eq!(file_offset, total_len, "多帧后 file_offset 必须等于流总字节数");
    }

    /// EOF 闭合性：读完所有帧后，下一次读取必须返回 Ok(None)
    #[test]
    fn read_frame_returns_none_after_stream_exhausted(
        payloads in proptest::collection::vec(any::<Vec<u8>>(), 0..10)
    ) {
        // Arrange
        let mut stream = Vec::new();
        for p in &payloads {
            encode_frame(&mut stream, p).expect("encode_frame 失败");
        }
        let mut reader = Cursor::new(stream);
        let mut file_offset = 0u64;

        // Act — 消耗所有帧
        for _ in &payloads {
            let _ = read_frame(&mut reader, &mut file_offset);
        }
        let offset_before_eof = file_offset;
        let after = read_frame(&mut reader, &mut file_offset);

        // Assert — 流耗尽后再读必须返回 Ok(None)，且 file_offset 不再增长
        prop_assert!(after.is_ok(), "流末尾再读必须返回 Ok 而非 Err");
        prop_assert!(after.unwrap().is_none(), "流末尾再读必须返回 None");
        prop_assert_eq!(file_offset, offset_before_eof, "EOF 时 file_offset 不应再增长");
    }

    /// header 区任意截断（< 8 字节）必返回 Ok(None)，绝不 panic
    #[test]
    fn read_frame_short_header_never_panics(
        len in 0usize..FRAME_HEADER_SIZE
    ) {
        // Arrange — 任意 0..8 字节的截断输入
        let data = vec![0xABu8; len];
        let mut reader = Cursor::new(data);
        let mut file_offset = 0u64;

        // Act — 读取（不应 panic）
        let result = read_frame(&mut reader, &mut file_offset);

        // Assert — header 区不足必返回 Ok(None)（EOF 转换分支）
        prop_assert!(result.is_ok(), "header 截断必须返回 Ok，绝不 panic/Err");
        prop_assert!(result.unwrap().is_none(), "header 截断必须返回 None");
    }
}
