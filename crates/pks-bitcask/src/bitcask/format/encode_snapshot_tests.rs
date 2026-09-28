//! 编解码字节快照回归（差距 #11：insta 机制在 bitcask 编解码面真实落地）
//!
//! **为什么快照该落在这里**：帧/payload 的字节布局是全仓「静默破坏」风险最高的面——
//! 改一个字段宽度、挪一次 TAG 常量、动一下 CRC 覆盖范围，功能测试往往**仍然全绿**
//! （编码/解码成对改动会互相抵消），但已落盘数据可能整体读不出、或跨版本不兼容。
//! 手写断言只能盯住"自己想得到的字段"，快照则把**整条字节序列**固化成可 diff 的基线：
//! 任何一位变化都会在 review 时显形，把"无意行为变更"从线上事故降级为一次 diff 审核。
//!
//! 口径：本文件只快照**纯函数编码器**的输出字节，不引入 I/O、时钟或随机源，
//! 因此结果逐位确定（同一平台/同一 toolchain 下稳定）。
//!
//! 首次运行生成 `snapshots/*.snap`（随源码提交）；有意变更布局时用
//! `cargo insta review` 审核并接受新基线，切勿无脑 `INSTA_UPDATE=always` 覆盖。

use super::*;

/// 十六进制小写、空格分组——便于人眼核对字段边界（MAGIC / len / payload / crc）。
fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{:02x}", b))
        .collect::<Vec<_>>()
        .join(" ")
}

/// 帧布局：`MAGIC(4) + payload_len(4, LE) + payload + crc32(4, LE)`。
#[test]
fn snapshot_encode_frame_layout() {
    let mut buf = Vec::new();
    encode_frame(&mut buf, b"hello").expect("encode_frame");
    insta::assert_snapshot!("encode_frame_hello", hex(&buf));
}

/// 空 payload 的帧（边界：len=0，CRC 覆盖 header+空 payload）。
#[test]
fn snapshot_encode_frame_empty_payload() {
    let mut buf = Vec::new();
    encode_frame(&mut buf, b"").expect("encode_frame empty");
    insta::assert_snapshot!("encode_frame_empty", hex(&buf));
}

/// 帧追加语义：向已有 buf 追加时，CRC 从 `start` 起算，不得覆盖前序字节。
#[test]
fn snapshot_encode_frame_append_semantics() {
    let mut buf = vec![0xAA, 0xBB];
    encode_frame(&mut buf, b"x").expect("encode_frame append");
    insta::assert_snapshot!("encode_frame_append", hex(&buf));
}

/// Insert payload 布局：`TAG(1) + ns_id(2, LE) + key_len(2, LE) + key + value_len(4, LE) + value + expires_at(8, LE)`。
#[test]
fn snapshot_encode_insert_payload_plain() {
    let buf = encode_insert_payload(1, b"user:1", b"alice", 0, false).expect("insert");
    insta::assert_snapshot!("encode_insert_payload_plain", hex(&buf));
}

/// Insert payload —— 加密标记位：只应改变 TAG 的最高位（ENCRYPTED_BIT），其余字节一致。
#[test]
fn snapshot_encode_insert_payload_encrypted() {
    let buf = encode_insert_payload(1, b"user:1", b"alice", 0, true).expect("insert enc");
    insta::assert_snapshot!("encode_insert_payload_encrypted", hex(&buf));
}

/// Remove payload 布局：`TAG(1) + ns_id(2, LE) + key_len(2, LE) + key`（无 value / expires）。
#[test]
fn snapshot_encode_remove_payload_layout() {
    let buf = encode_remove_payload(7, b"user:1").expect("remove");
    insta::assert_snapshot!("encode_remove_payload", hex(&buf));
}

/// VLog Insert payload 布局（大 value 分离到 vLog 后，主日志只留指针）：
/// `TAG(1) + ns_id(2) + key_len(2) + key + vlog_segment(2) + vlog_offset(4) + vlog_value_len(4) + expires_at(8)`。
#[test]
fn snapshot_encode_vlog_insert_payload_layout() {
    let buf = encode_vlog_insert_payload(1, b"big", 2, 1024, 65536, 0).expect("vlog insert");
    insta::assert_snapshot!("encode_vlog_insert_payload", hex(&buf));
}

/// Namespace payload 带索引元数据：`TAG(1) + ns_id(2) + name_len(2) + name + meta_len(2) + index_meta(JSON)`。
#[test]
fn snapshot_encode_namespace_payload_with_indexed_fields() {
    let fields = vec!["email".to_string(), "age".to_string()];
    let buf = encode_namespace_payload(3, b"users", &fields).expect("namespace");
    insta::assert_snapshot!("encode_namespace_payload_indexed", hex(&buf));
}

/// Namespace payload 无索引元数据：meta_len 必须为 0（字节布局与旧格式兼容的关键位）。
#[test]
fn snapshot_encode_namespace_payload_without_indexed_fields() {
    let buf = encode_namespace_payload(3, b"users", &[]).expect("namespace empty");
    insta::assert_snapshot!("encode_namespace_payload_plain", hex(&buf));
}
