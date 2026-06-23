//! 增量 delta 载荷编码
//!
//! 对已有 `write_delta` 回调产生的块载荷做轻量压缩：连续相同字节用
//! run-length 表示。当前文件格式不携带基线块，因此只实现可独立解码的 RLE。

use std::io;

const DELTA_PAYLOAD_MAGIC: &[u8; 4] = b"PDR2";
const TAG_RUN_LENGTH: u8 = 1;
const MIN_REPEAT_RUN: usize = 4;

/// #28 FIX: delta payload 最大允许长度，防止恶意数据触发 OOM
const MAX_DELTA_PAYLOAD_LEN: usize = 256 * 1024 * 1024; // 256MB

#[derive(Debug, Clone, PartialEq, Eq)]
enum RunLength {
    Literal(Vec<u8>),
    Repeat { byte: u8, len: usize },
}

pub(crate) fn encode_delta_payload(raw: &[u8]) -> Vec<u8> {
    let runs = coalesce_run_length(raw);
    let run_length_size = encoded_run_length_size(&runs);
    if run_length_size >= raw.len() {
        return raw.to_vec();
    }

    let mut out = Vec::with_capacity(run_length_size);
    out.extend_from_slice(DELTA_PAYLOAD_MAGIC);
    out.push(TAG_RUN_LENGTH);
    out.extend_from_slice(&(raw.len() as u32).to_le_bytes());
    out.extend_from_slice(&(runs.len() as u32).to_le_bytes());
    for run in runs {
        match run {
            RunLength::Literal(bytes) => {
                out.push(0);
                out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
                out.extend_from_slice(&bytes);
            }
            RunLength::Repeat { byte, len } => {
                out.push(1);
                out.extend_from_slice(&(len as u32).to_le_bytes());
                out.push(byte);
            }
        }
    }
    out
}

pub(crate) fn decode_delta_payload(stored: &[u8]) -> io::Result<Vec<u8>> {
    if !stored.starts_with(DELTA_PAYLOAD_MAGIC) {
        return Ok(stored.to_vec());
    }
    if stored.len() < 13 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "delta payload header truncated",
        ));
    }
    if stored[4] != TAG_RUN_LENGTH {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unsupported delta payload tag",
        ));
    }

    let original_len = u32::from_le_bytes(stored[5..9].try_into().unwrap()) as usize;
    let run_count = u32::from_le_bytes(stored[9..13].try_into().unwrap()) as usize;
    // #28 FIX: 校验 original_len 上限，防止恶意数据触发 OOM
    if original_len > MAX_DELTA_PAYLOAD_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("delta payload original_len {} exceeds max {}", original_len, MAX_DELTA_PAYLOAD_LEN),
        ));
    }
    let mut pos = 13;
    let mut out = Vec::with_capacity(original_len);

    for _ in 0..run_count {
        if pos + 5 > stored.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "delta run header truncated",
            ));
        }
        let tag = stored[pos];
        pos += 1;
        let len = u32::from_le_bytes(stored[pos..pos + 4].try_into().unwrap()) as usize;
        pos += 4;

        match tag {
            0 => {
                if pos + len > stored.len() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "delta literal run truncated",
                    ));
                }
                out.extend_from_slice(&stored[pos..pos + len]);
                pos += len;
            }
            1 => {
                if pos >= stored.len() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "delta repeat run truncated",
                    ));
                }
                out.extend(std::iter::repeat(stored[pos]).take(len));
                pos += 1;
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid delta run tag",
                ));
            }
        }
    }

    if out.len() != original_len {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "delta payload length mismatch",
        ));
    }
    Ok(out)
}

fn coalesce_run_length(raw: &[u8]) -> Vec<RunLength> {
    let mut runs = Vec::new();
    let mut literal = Vec::new();
    let mut pos = 0;

    while pos < raw.len() {
        let byte = raw[pos];
        let mut end = pos + 1;
        while end < raw.len() && raw[end] == byte {
            end += 1;
        }

        let len = end - pos;
        if len >= MIN_REPEAT_RUN {
            flush_literal(&mut runs, &mut literal);
            runs.push(RunLength::Repeat { byte, len });
        } else {
            literal.extend_from_slice(&raw[pos..end]);
        }
        pos = end;
    }

    flush_literal(&mut runs, &mut literal);
    runs
}

fn flush_literal(runs: &mut Vec<RunLength>, literal: &mut Vec<u8>) {
    if !literal.is_empty() {
        runs.push(RunLength::Literal(std::mem::take(literal)));
    }
}

fn encoded_run_length_size(runs: &[RunLength]) -> usize {
    let mut size = DELTA_PAYLOAD_MAGIC.len() + 1 + 4 + 4;
    for run in runs {
        size += 1 + 4;
        size += match run {
            RunLength::Literal(bytes) => bytes.len(),
            RunLength::Repeat { .. } => 1,
        };
    }
    size
}
