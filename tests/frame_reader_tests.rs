//! Bitcask 帧流式读取模块 AAA 精确断言测试
//!
//! 覆盖 read_frame 的全部代码路径（铁律 16/17）：
//! - 正常路径：成功读取完整帧（含空/大/多帧 payload）
//! - header EOF：空输入 / 不完整 header → Ok(None)
//! - payload/CRC 截断：UnexpectedEof → Err
//! - 非 EOF IO 错误：自定义 reader 注入 Other 错误 → Err 原样传播
//! - 魔数校验：错误魔数 → Err(InvalidData)
//! - CRC 校验：CRC 不匹配 → Err(InvalidData)
//! - Offset 更新：file_offset 正确累加

use pks_db::storage::bitcask::format::{FRAME_HEADER_SIZE, MAGIC, encode_frame, read_frame};
use std::io::{self, Cursor, Read};

/// 构造一个有效的测试帧（magic + len + payload + crc32）
fn create_test_frame(payload: &[u8]) -> Vec<u8> {
    let mut frame = Vec::new();
    encode_frame(&mut frame, payload).expect("编码帧失败");
    frame
}

/// 读取完整帧应返回 payload 和正确的偏移量
#[test]
fn read_frame_complete_frame_returns_payload_and_offset() {
    // Arrange — 构造一个完整的有效帧
    let payload = b"test_payload_data";
    let frame = create_test_frame(payload);
    let mut reader = Cursor::new(frame);
    let mut file_offset = 0u64;

    // Act — 读取帧
    let result = read_frame(&mut reader, &mut file_offset);

    // Assert — 应成功返回 payload 和偏移量
    assert!(result.is_ok(), "读取完整帧应成功");
    let (returned_payload, offset) = result.unwrap().expect("完整帧应返回 Some");
    assert_eq!(
        returned_payload,
        payload.to_vec(),
        "返回的 payload 应与原始数据相同"
    );
    assert_eq!(
        offset, FRAME_HEADER_SIZE as u64,
        "偏移量应指向 payload 起始位置"
    );
    assert_eq!(
        file_offset,
        (FRAME_HEADER_SIZE + payload.len() + 4) as u64,
        "file_offset 应更新到帧结束位置"
    );
}

/// 读取空输入应返回 None（header EOF）
#[test]
fn read_frame_empty_input_returns_none() {
    // Arrange — 构造空输入
    let mut reader = Cursor::new(Vec::new());
    let mut file_offset = 0u64;

    // Act — 读取帧
    let result = read_frame(&mut reader, &mut file_offset);

    // Assert — 应返回 Ok(None)，且 file_offset 未变
    assert!(result.is_ok(), "EOF 不应返回错误");
    assert!(result.unwrap().is_none(), "EOF 应返回 None");
    assert_eq!(file_offset, 0, "EOF 时 file_offset 不应更新");
}

/// 不完整的帧头（少于 8 字节）应返回 None（header EOF）
#[test]
fn read_frame_incomplete_header_returns_none() {
    // Arrange — 构造不完整的帧头（只有 4 字节）
    let incomplete_header = vec![0u8; 4];
    let mut reader = Cursor::new(incomplete_header);
    let mut file_offset = 0u64;

    // Act — 读取帧
    let result = read_frame(&mut reader, &mut file_offset);

    // Assert — 应返回 Ok(None)
    assert!(result.is_ok(), "不完整帧头应返回 Ok(None)");
    assert!(result.unwrap().is_none(), "不完整帧头应返回 None");
}

/// 错误的魔数应返回 InvalidData 错误
#[test]
fn read_frame_bad_magic_returns_error() {
    // Arrange — 构造错误魔数的帧（仅需 8 字节 header 即可触发 magic 校验）
    let bad_magic = 0xDEADBEEFu32;
    let mut header = Vec::new();
    header.extend_from_slice(&bad_magic.to_le_bytes());
    header.extend_from_slice(&0u32.to_le_bytes()); // payload_len = 0
    let mut reader = Cursor::new(header);
    let mut file_offset = 0u64;

    // Act — 读取帧
    let result = read_frame(&mut reader, &mut file_offset);

    // Assert — 应返回 InvalidData 错误，且 file_offset 已累加 header 大小
    assert!(result.is_err(), "错误魔数应返回错误");
    let err = result.unwrap_err();
    assert_eq!(
        err.kind(),
        io::ErrorKind::InvalidData,
        "错误类型应为 InvalidData"
    );
    let error_msg = err.to_string();
    assert!(
        error_msg.contains("bad magic"),
        "错误消息应包含 'bad magic'，实际为 {error_msg}"
    );
    assert!(
        error_msg.contains(&format!("{bad_magic:#x}")),
        "错误消息应包含错误魔数值，实际为 {error_msg}"
    );
    assert_eq!(
        file_offset, FRAME_HEADER_SIZE as u64,
        "magic 校验失败时 file_offset 应已累加 header 大小"
    );
}

/// payload 部分截断应返回 UnexpectedEof 错误
#[test]
fn read_frame_truncated_payload_returns_unexpected_eof() {
    // Arrange — 构造 header 声明 N 字节 payload 但实际不足
    let declared_len = 100u32;
    let mut frame = Vec::new();
    frame.extend_from_slice(&MAGIC.to_le_bytes());
    frame.extend_from_slice(&declared_len.to_le_bytes());
    // 只给 10 字节 payload（声明 100）
    frame.extend_from_slice(&vec![0u8; 10]);
    let mut reader = Cursor::new(frame);
    let mut file_offset = 0u64;

    // Act — 读取帧
    let result = read_frame(&mut reader, &mut file_offset);

    // Assert — 应返回 UnexpectedEof 错误
    assert!(result.is_err(), "payload 截断应返回错误");
    assert_eq!(
        result.unwrap_err().kind(),
        io::ErrorKind::UnexpectedEof,
        "payload 截断错误类型应为 UnexpectedEof"
    );
}

/// CRC 部分截断应返回 UnexpectedEof 错误
#[test]
fn read_frame_truncated_crc_returns_unexpected_eof() {
    // Arrange — 构造完整 header + payload 但 CRC 只给 2 字节（需 4）
    let payload = b"test_data";
    let mut frame = Vec::new();
    frame.extend_from_slice(&MAGIC.to_le_bytes());
    frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    frame.extend_from_slice(payload);
    frame.extend_from_slice(&[0u8; 2]); // 只给 2 字节 CRC（需 4）
    let mut reader = Cursor::new(frame);
    let mut file_offset = 0u64;

    // Act — 读取帧
    let result = read_frame(&mut reader, &mut file_offset);

    // Assert — 应返回 UnexpectedEof 错误
    assert!(result.is_err(), "CRC 截断应返回错误");
    assert_eq!(
        result.unwrap_err().kind(),
        io::ErrorKind::UnexpectedEof,
        "CRC 截断错误类型应为 UnexpectedEof"
    );
}

/// CRC 校验失败应返回 InvalidData 错误
#[test]
fn read_frame_crc_mismatch_returns_error() {
    // Arrange — 构造 CRC 校验失败的帧
    let payload = b"test_data";
    let mut frame = Vec::new();
    frame.extend_from_slice(&MAGIC.to_le_bytes());
    frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    frame.extend_from_slice(payload);
    // 写入错误的 CRC
    frame.extend_from_slice(&0xBADBAD00u32.to_le_bytes());
    let mut reader = Cursor::new(frame);
    let mut file_offset = 0u64;

    // Act — 读取帧
    let result = read_frame(&mut reader, &mut file_offset);

    // Assert — 应返回 InvalidData 错误
    assert!(result.is_err(), "CRC 不匹配应返回错误");
    let err = result.unwrap_err();
    assert_eq!(
        err.kind(),
        io::ErrorKind::InvalidData,
        "错误类型应为 InvalidData"
    );
    let error_msg = err.to_string();
    assert!(
        error_msg.contains("crc mismatch"),
        "错误消息应包含 'crc mismatch'，实际为 {error_msg}"
    );
}

/// 空 payload 帧应正确读取
#[test]
fn read_frame_empty_payload_works() {
    // Arrange — 构造空 payload 的帧
    let frame = create_test_frame(b"");
    let mut reader = Cursor::new(frame);
    let mut file_offset = 0u64;

    // Act — 读取帧
    let result = read_frame(&mut reader, &mut file_offset);

    // Assert — 应成功返回空 payload
    assert!(result.is_ok(), "空 payload 帧应成功读取");
    let (returned_payload, offset) = result.unwrap().expect("空 payload 帧应返回 Some");
    assert_eq!(returned_payload, Vec::<u8>::new(), "返回的 payload 应为空");
    assert_eq!(
        offset, FRAME_HEADER_SIZE as u64,
        "偏移量应指向 payload 起始位置"
    );
}

/// 连续读取多帧应依次返回每个 payload
#[test]
fn read_frame_multiple_frames_sequentially() {
    // Arrange — 构造三个连续的帧
    let payloads: &[&[u8]] = &[b"first_frame", b"second_frame", b"third_frame"];
    let mut frame_data = Vec::new();
    for p in payloads {
        frame_data.extend_from_slice(&create_test_frame(p));
    }
    let mut reader = Cursor::new(frame_data);
    let mut file_offset = 0u64;

    // Act + Assert — 连续读取三帧
    for expected in payloads {
        let (got, _) = read_frame(&mut reader, &mut file_offset)
            .expect("读取应成功")
            .expect("应返回 Some 而非 EOF");
        assert_eq!(got, expected.to_vec(), "payload 应按序返回");
    }
}

/// 大 payload 帧（1MB）应正确读取
#[test]
fn read_frame_large_payload_works() {
    // Arrange — 构造大 payload（1MB）
    let large_payload: Vec<u8> = (0..1024 * 1024).map(|i| (i % 256) as u8).collect();
    let frame = create_test_frame(&large_payload);
    let mut reader = Cursor::new(frame);
    let mut file_offset = 0u64;

    // Act — 读取大帧
    let result = read_frame(&mut reader, &mut file_offset);

    // Assert — 应成功读取大 payload
    assert!(result.is_ok(), "大 payload 帧应成功读取");
    let (returned_payload, offset) = result.unwrap().expect("大 payload 帧应返回 Some");
    assert_eq!(
        returned_payload, large_payload,
        "返回的大 payload 应与原始数据相同"
    );
    assert_eq!(offset, FRAME_HEADER_SIZE as u64, "大帧 offset 应正确");
    assert_eq!(
        file_offset,
        (FRAME_HEADER_SIZE + large_payload.len() + 4) as u64,
        "大帧 file_offset 应正确"
    );
}

/// 非零初始 file_offset 应正确累加
#[test]
fn read_frame_nonzero_initial_offset_accumulates() {
    // Arrange — 设置非零初始偏移量
    let initial_offset = 1000u64;
    let payload = b"test";
    let frame = create_test_frame(payload);
    let mut reader = Cursor::new(frame);
    let mut file_offset = initial_offset;

    // Act — 读取帧
    let result = read_frame(&mut reader, &mut file_offset);

    // Assert — 应正确累加偏移量
    assert!(result.is_ok(), "读取应成功");
    let expected_offset = initial_offset + (FRAME_HEADER_SIZE + payload.len() + 4) as u64;
    assert_eq!(
        file_offset, expected_offset,
        "file_offset 应在初始值上正确累加"
    );
}

/// 非 EOF 的底层 IO 错误应原样传播为 Err
#[test]
fn read_frame_io_error_other_than_eof_propagates() {
    // Arrange — 使用会在首次读取时返回 Other 错误的 reader
    let mut reader = FailingReader::new(io::Error::new(io::ErrorKind::Other, "disk failure"));
    let mut file_offset = 0u64;

    // Act — 读取帧
    let result = read_frame(&mut reader, &mut file_offset);

    // Assert — 应返回原始 Other 错误（而非被转换成 Ok(None)）
    assert!(result.is_err(), "非 EOF 错误应返回错误");
    assert_eq!(
        result.unwrap_err().kind(),
        io::ErrorKind::Other,
        "错误类型应保留为 Other"
    );
}

/// 帧读取完后，再次读取应返回 None（流末尾）
#[test]
fn read_frame_eof_after_consuming_all_frames() {
    // Arrange — 构造单帧数据
    let frame = create_test_frame(b"only_frame");
    let mut reader = Cursor::new(frame);
    let mut file_offset = 0u64;

    // Act — 读取第一帧（成功）后再读一次
    let first = read_frame(&mut reader, &mut file_offset);
    let second = read_frame(&mut reader, &mut file_offset);

    // Assert — 第一次返回 Some，第二次返回 None（恰好流末尾，header 0 字节 → EOF）
    assert!(first.is_ok(), "第一帧应成功");
    assert!(first.unwrap().is_some(), "第一帧应返回 Some");
    assert!(second.is_ok(), "流末尾再读应返回 Ok 而非 Err");
    assert!(second.unwrap().is_none(), "流末尾再读应返回 None");
}

/// 一个在首次 read 时返回预设错误的 reader，用于触发非 EOF 错误分支
struct FailingReader {
    err: io::Error,
}

impl FailingReader {
    fn new(err: io::Error) -> Self {
        Self { err }
    }
}

impl Read for FailingReader {
    fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
        // 克隆错误以允许多次调用（read_exact 会重试）
        Err(io::Error::new(self.err.kind(), self.err.to_string()))
    }
}
