//! PaxBackend WAL entry 编解码（纯二进制，零 JSON 序列化）
//!
//! ## 背景
//!
//! 此模块是原 `pax_wal` 模块的编解码部分，在删除 `PaxWalManager`（引擎层 WAL
//! 管理器）后保留为纯编解码工具。
//!
//! **架构变化**：原 `PaxWalManager` 是 `GroupCommitWal` 之上的薄包装层，自身不做
//! 攒批（攒批由 `GroupCommitWal` 的 1ms 窗口完成，可配 `max_batch_wait`）。它只做 `PaxWalOp → WalEntry`
//! 的编码转换。删除后，`PaxBackend` 直接持有 `Option<Arc<GroupCommitWal>>`，DML 路径
//! 用此模块的编解码函数构造 `WalEntry` 后直接调 `GroupCommitWal::write()`。
//!
//! 单机模式和分布式模式走同一套 WAL 逻辑：入口处 `GroupCommitWal` 统一攒批 + fsync。
//!
//! ## 编码格式
//!
//! ```text
//! PaxWalEntry:
//!   [table_len:u16][table_bytes][key:i64 LE][op_tag:u8][op_data...]
//! PaxWalOp::Insert/Update:
//!   [tag:0x01/0x02][num_fields:u16]([name_len:u16][name_bytes][value_tag+value_data]...)
//! PaxWalOp::Delete:
//!   [tag:0x03]
//! Value 编码:
//!   Null→[0x00] Bool→[0x01][0|1] I64→[0x02][8B] F64→[0x03][8B]
//!   String→[0x04][len:u32][bytes] Array→[0x05][len:u32][json_bytes] Object→[0x06][len:u32][json_bytes]
//! ```

use std::collections::HashMap;
use std::io;

// ─── 操作标签 ───────────────────────────────────────────────────
pub const OP_INSERT: u8 = 0x01;
pub const OP_UPDATE: u8 = 0x02;
pub const OP_DELETE: u8 = 0x03;

// ─── 值类型标签 ─────────────────────────────────────────────────
const TAG_NULL: u8 = 0x00;
const TAG_BOOL: u8 = 0x01;
const TAG_I64: u8 = 0x02;
const TAG_F64: u8 = 0x03;
const TAG_STRING: u8 = 0x04;
// H110 修复：Array/Object 专用 tag，避免字符串启发式误解析。
const TAG_ARRAY: u8 = 0x05;
const TAG_OBJECT: u8 = 0x06;

/// WAL 操作条目（对应一条 `WalEntry.data` 的解码结果）
#[derive(Debug, Clone)]
pub struct PaxWalEntry {
    pub table: String,
    pub key: i64,
    pub op: PaxWalOp,
}

/// WAL 操作类型
///
/// - `Insert`/`Update` 携带完整字段名+值的 HashMap（支持部分列更新）
/// - `Delete` 无负载
#[derive(Debug, Clone)]
pub enum PaxWalOp {
    Insert(HashMap<String, serde_json::Value>),
    Update(HashMap<String, serde_json::Value>),
    Delete,
}

impl PaxWalEntry {
    /// 编码为二进制（存入 `WalEntry.data`）
    pub fn encode(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(128);
        let tb = self.table.as_bytes();
        buf.extend_from_slice(&(tb.len() as u16).to_le_bytes());
        buf.extend_from_slice(tb);
        buf.extend_from_slice(&self.key.to_le_bytes());
        match &self.op {
            PaxWalOp::Insert(f) => {
                buf.push(OP_INSERT);
                encode_fields(&mut buf, f);
            }
            PaxWalOp::Update(f) => {
                buf.push(OP_UPDATE);
                encode_fields(&mut buf, f);
            }
            PaxWalOp::Delete => buf.push(OP_DELETE),
        }
        buf
    }

    /// 从二进制解码（读 `WalEntry.data` 时调用）
    pub fn decode(data: &[u8]) -> io::Result<Self> {
        let mut pos = 0;
        if data.len() < 2 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "tlen"));
        }
        let tlen = match data[pos..pos + 2].try_into() {
            Ok(b) => u16::from_le_bytes(b) as usize,
            Err(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "tlen try_into",
                ));
            }
        };
        pos += 2;
        if pos + tlen > data.len() {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "tbl"));
        }
        let table = String::from_utf8_lossy(&data[pos..pos + tlen]).to_string();
        pos += tlen;
        if pos + 8 > data.len() {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "key"));
        }
        let key = match data[pos..pos + 8].try_into() {
            Ok(b) => i64::from_le_bytes(b),
            Err(_) => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "key try_into")),
        };
        pos += 8;
        if pos >= data.len() {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "op"));
        }
        let op_tag = data[pos];
        pos += 1;
        let op = match op_tag {
            OP_INSERT => PaxWalOp::Insert(decode_fields(data, &mut pos)?),
            OP_UPDATE => PaxWalOp::Update(decode_fields(data, &mut pos)?),
            OP_DELETE => PaxWalOp::Delete,
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("bad op {}", op_tag),
                ));
            }
        };
        Ok(PaxWalEntry { table, key, op })
    }
}

// ─── 字段编解码 ─────────────────────────────────────────────────

fn encode_fields(buf: &mut Vec<u8>, fields: &HashMap<String, serde_json::Value>) {
    // STORAGE-009 修复：字段数超过 u16::MAX 会静默截断导致后续 name/value 偏移错位。
    if fields.len() > u16::MAX as usize {
        tracing::error!(
            field_count = fields.len(),
            "field count {} exceeds u16::MAX (65535); only the first 65535 fields are encoded (STORAGE-009)",
            fields.len()
        );
    }
    let count = fields.len().min(u16::MAX as usize);
    buf.extend_from_slice(&(count as u16).to_le_bytes());
    for (name, value) in fields.iter().take(count) {
        let nb = name.as_bytes();
        buf.extend_from_slice(&(nb.len() as u16).to_le_bytes());
        buf.extend_from_slice(nb);
        encode_value(buf, value);
    }
}

fn decode_fields(data: &[u8], pos: &mut usize) -> io::Result<HashMap<String, serde_json::Value>> {
    if *pos + 2 > data.len() {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "nfields"));
    }
    let num = u16::from_le_bytes([data[*pos], data[*pos + 1]]) as usize;
    *pos += 2;
    let mut fields = HashMap::with_capacity(num);
    for _ in 0..num {
        if *pos + 2 > data.len() {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "nlen"));
        }
        let nlen = u16::from_le_bytes([data[*pos], data[*pos + 1]]) as usize;
        *pos += 2;
        if *pos + nlen > data.len() {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "name"));
        }
        let name = String::from_utf8_lossy(&data[*pos..*pos + nlen]).to_string();
        *pos += nlen;
        let value = decode_value(data, pos)?;
        fields.insert(name, value);
    }
    Ok(fields)
}

fn encode_value(buf: &mut Vec<u8>, v: &serde_json::Value) {
    match v {
        serde_json::Value::Null => buf.push(TAG_NULL),
        serde_json::Value::Bool(b) => {
            buf.push(TAG_BOOL);
            buf.push(if *b { 1 } else { 0 });
        }
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                buf.push(TAG_I64);
                buf.extend_from_slice(&i.to_le_bytes());
            } else if let Some(f) = n.as_f64() {
                buf.push(TAG_F64);
                buf.extend_from_slice(&f.to_le_bytes());
            } else {
                buf.push(TAG_NULL);
            }
        }
        serde_json::Value::String(s) => {
            buf.push(TAG_STRING);
            let sb = s.as_bytes();
            // B77: u32 存储字符串长度，避免 >65535 字节截断
            buf.extend_from_slice(&(sb.len() as u32).to_le_bytes());
            buf.extend_from_slice(sb);
        }
        // H110 修复：Array/Object 专用 tag，编码为 JSON 字符串体。
        array_or_object => {
            let tag = match array_or_object {
                serde_json::Value::Array(_) => TAG_ARRAY,
                _ => TAG_OBJECT,
            };
            buf.push(tag);
            let json_str = array_or_object.to_string();
            let jb = json_str.as_bytes();
            buf.extend_from_slice(&(jb.len() as u32).to_le_bytes());
            buf.extend_from_slice(jb);
        }
    }
}

fn decode_value(data: &[u8], pos: &mut usize) -> io::Result<serde_json::Value> {
    if *pos >= data.len() {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "tag"));
    }
    let tag = data[*pos];
    *pos += 1;
    match tag {
        TAG_NULL => Ok(serde_json::Value::Null),
        TAG_BOOL => {
            if *pos >= data.len() {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "bool"));
            }
            let b = data[*pos] != 0;
            *pos += 1;
            Ok(serde_json::Value::Bool(b))
        }
        TAG_I64 => {
            if *pos + 8 > data.len() {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "i64"));
            }
            let v = i64::from_le_bytes([
                data[*pos],
                data[*pos + 1],
                data[*pos + 2],
                data[*pos + 3],
                data[*pos + 4],
                data[*pos + 5],
                data[*pos + 6],
                data[*pos + 7],
            ]);
            *pos += 8;
            Ok(serde_json::Value::Number(v.into()))
        }
        TAG_F64 => {
            if *pos + 8 > data.len() {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "f64"));
            }
            let v = f64::from_le_bytes([
                data[*pos],
                data[*pos + 1],
                data[*pos + 2],
                data[*pos + 3],
                data[*pos + 4],
                data[*pos + 5],
                data[*pos + 6],
                data[*pos + 7],
            ]);
            *pos += 8;
            Ok(serde_json::Number::from_f64(v)
                .map(serde_json::Value::Number)
                .unwrap_or(serde_json::Value::Null))
        }
        TAG_STRING => {
            if *pos + 4 > data.len() {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "len"));
            }
            let len =
                u32::from_le_bytes([data[*pos], data[*pos + 1], data[*pos + 2], data[*pos + 3]])
                    as usize;
            *pos += 4;
            if *pos + len > data.len() {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "str"));
            }
            let s = String::from_utf8_lossy(&data[*pos..*pos + len]).to_string();
            *pos += len;
            Ok(serde_json::Value::String(s))
        }
        TAG_ARRAY | TAG_OBJECT => {
            if *pos + 4 > data.len() {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "len"));
            }
            let len =
                u32::from_le_bytes([data[*pos], data[*pos + 1], data[*pos + 2], data[*pos + 3]])
                    as usize;
            *pos += 4;
            if *pos + len > data.len() {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "json"));
            }
            let s = std::str::from_utf8(&data[*pos..*pos + len])
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "json utf8"))?;
            *pos += len;
            serde_json::from_str::<serde_json::Value>(s).map_err(|e| {
                io::Error::new(io::ErrorKind::InvalidData, format!("json decode: {e}"))
            })
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("bad tag {}", tag),
        )),
    }
}

// ═══ R1（plan41-coverage-closure）：PaxWalEntry 编解码矩阵——三操作 × 值类型
// 全谱（含 H110 Array/Object 专用 tag）× 截断/脏值容错 ═══
#[cfg(test)]
mod wal_codec_deep_tests {
    use super::*;

    fn roundtrip(e: PaxWalEntry) -> PaxWalEntry {
        let bytes = e.encode();
        PaxWalEntry::decode(&bytes).expect("解码")
    }

    #[test]
    fn insert_all_value_types_roundtrip() {
        let fields: HashMap<String, serde_json::Value> = [
            ("n", serde_json::json!(-42)),
            ("f", serde_json::json!(2.5)),
            ("s", serde_json::json!("txt")),
            ("b", serde_json::json!(true)),
            ("z", serde_json::Value::Null),
            ("arr", serde_json::json!([1, "a", null])),
            ("obj", serde_json::json!({"k": "v"})),
            ("unicode", serde_json::json!("数据库")),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        let back = roundtrip(PaxWalEntry {
            table: "t1".into(),
            key: i64::MAX,
            op: PaxWalOp::Insert(fields.clone()),
        });
        assert_eq!(back.table, "t1");
        assert_eq!(back.key, i64::MAX);
        match back.op {
            PaxWalOp::Insert(f) => {
                assert_eq!(f.len(), fields.len(), "字段数守恒");
                assert_eq!(f["n"], serde_json::json!(-42));
                assert_eq!(f["f"], serde_json::json!(2.5));
                assert_eq!(f["s"], serde_json::json!("txt"));
                assert_eq!(f["b"], serde_json::json!(true));
                assert_eq!(f["z"], serde_json::Value::Null);
                // H110：Array/Object 专用 tag 保结构（不落字符串启发式）
                assert!(f["arr"].is_array(), "数组保数组");
                assert_eq!(f["arr"][0], serde_json::json!(1));
                assert!(f["obj"].is_object(), "对象保对象");
                assert_eq!(f["unicode"], serde_json::json!("数据库"));
            }
            other => panic!("op 类型错: {other:?}"),
        }
    }

    #[test]
    fn update_partial_fields_roundtrip() {
        let fields: HashMap<String, serde_json::Value> =
            [("v".to_string(), serde_json::json!(99))].into_iter().collect();
        let back = roundtrip(PaxWalEntry {
            table: "u".into(),
            key: -7,
            op: PaxWalOp::Update(fields),
        });
        match back.op {
            PaxWalOp::Update(f) => assert_eq!(f["v"], serde_json::json!(99)),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn delete_no_payload_roundtrip() {
        let e = PaxWalEntry { table: "d".into(), key: 5, op: PaxWalOp::Delete };
        let bytes = e.encode();
        // Delete 无负载：编码就是头（2+len+8+1 tag）——最小帧
        assert!(bytes.len() < 20, "Delete 帧无字段负载");
        let back = roundtrip(e);
        assert!(matches!(back.op, PaxWalOp::Delete));
    }

    #[test]
    fn empty_table_name_and_empty_fields() {
        let back = roundtrip(PaxWalEntry {
            table: String::new(),
            key: 0,
            op: PaxWalOp::Insert(HashMap::new()),
        });
        assert_eq!(back.table, "");
        match back.op {
            PaxWalOp::Insert(f) => assert!(f.is_empty()),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn decode_truncated_errors_not_panics() {
        let full = PaxWalEntry {
            table: "tt".into(),
            key: 1,
            op: PaxWalOp::Insert([("a".to_string(), serde_json::json!(1))].into_iter().collect()),
        }
        .encode();
        // 逐级截断：1..len 全部要么 Err 要么成功解码，绝不 panic
        for cut in 0..full.len() {
            let r = PaxWalEntry::decode(&full[..cut]);
            // 空/近空输入：Err（UnexpectedEof 家族）
            if cut < 3 {
                assert!(r.is_err(), "cut={cut} 应 Err");
            }
            let _ = r; // 关键断言：不 panic
        }
        assert!(PaxWalEntry::decode(&[]).is_err());
    }

    #[test]
    fn decode_garbage_tail_ignored_or_err() {
        // 合法帧 + 垃圾尾巴：解码器行为锁定（不 panic 是底线）
        let mut bytes = PaxWalEntry {
            table: "g".into(),
            key: 1,
            op: PaxWalOp::Delete,
        }
        .encode();
        bytes.extend_from_slice(&[0xFF; 8]);
        let _ = PaxWalEntry::decode(&bytes); // 不 panic 即可
    }

    #[test]
    fn op_tag_constants_stable() {
        // wire 稳定性：操作/类型 tag 是磁盘契约
        assert_eq!(OP_INSERT, 0x01);
        assert_eq!(OP_UPDATE, 0x02);
        assert_eq!(OP_DELETE, 0x03);
    }

    // ─── 深靶补测（mutation 前置）：字节级语义与脏数据双路 ───

    /// bool false 编码字节 0（true→1 已在往返矩阵覆盖，false 分支单独钉）。
    #[test]
    fn bool_false_encodes_zero_byte() {
        let e = PaxWalEntry {
            table: "t".into(),
            key: 1,
            op: PaxWalOp::Insert([("b".to_string(), serde_json::json!(false))]
                .into_iter()
                .collect()),
        };
        let bytes = e.encode();
        // 值段最后一个字节是 bool payload = 0
        assert_eq!(*bytes.last().unwrap(), 0, "false 编码为 0 字节");
        let back = PaxWalEntry::decode(&bytes).unwrap();
        match back.op {
            PaxWalOp::Insert(f) => assert_eq!(f["b"], serde_json::json!(false)),
            other => panic!("{other:?}"),
        }
    }

    /// bool 解码非零字节语义：0x07 ≠ 0 → true（磁盘容错口径，非严格 0/1 校验）。
    #[test]
    fn bool_nonzero_byte_decodes_true() {
        let mut bytes = PaxWalEntry {
            table: "t".into(),
            key: 1,
            op: PaxWalOp::Insert([("b".to_string(), serde_json::json!(true))]
                .into_iter()
                .collect()),
        }
        .encode();
        let n = bytes.len();
        bytes[n - 1] = 0x07;
        let back = PaxWalEntry::decode(&bytes).unwrap();
        match back.op {
            PaxWalOp::Insert(f) => assert_eq!(f["b"], serde_json::json!(true)),
            other => panic!("{other:?}"),
        }
    }

    /// u64 超出 i64 域：encode_value 走 as_f64 分支（TAG_F64），解回 f64 近似值不丢 tag。
    #[test]
    fn u64_beyond_i64_falls_to_f64() {
        let big = 18_446_744_073_709_551_615u64;
        let e = PaxWalEntry {
            table: "t".into(),
            key: 1,
            op: PaxWalOp::Insert([("n".to_string(), serde_json::json!(big))]
                .into_iter()
                .collect()),
        };
        let bytes = e.encode();
        // 落在 F64 tag（0x03）：i64 分支装不下，f64 分支兜底
        let value_tag_pos = bytes.len() - 9; // f64 payload 8 字节前的 tag
        assert_eq!(bytes[value_tag_pos], 0x03, "u64 溢出走 F64 tag");
        let back = PaxWalEntry::decode(&bytes).unwrap();
        match back.op {
            PaxWalOp::Insert(f) => {
                assert_eq!(f["n"].as_f64().unwrap(), 18_446_744_073_709_551_615.0);
            }
            other => panic!("{other:?}"),
        }
    }

    /// f64 负零与极值往返（from_f64 全保真域）。
    #[test]
    fn f64_specials_roundtrip() {
        let fields: HashMap<String, serde_json::Value> = [
            ("a", serde_json::json!(-0.0)),
            ("b", serde_json::json!(f64::MAX)),
            ("c", serde_json::json!(-f64::MIN)),
            ("d", serde_json::json!(f64::MIN_POSITIVE)),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        let back = roundtrip(PaxWalEntry {
            table: "t".into(),
            key: 0,
            op: PaxWalOp::Insert(fields),
        });
        match back.op {
            PaxWalOp::Insert(f) => {
                assert_eq!(f["a"].as_f64().unwrap(), -0.0);
                assert_eq!(f["b"].as_f64().unwrap(), f64::MAX);
                assert_eq!(f["c"].as_f64().unwrap(), -f64::MIN);
                assert!(f["d"].as_f64().unwrap() > 0.0);
            }
            other => panic!("{other:?}"),
        }
    }

    /// 未知 op tag → InvalidData（不是 UnexpectedEof）。
    #[test]
    fn bad_op_tag_invalid_data() {
        let mut bytes = vec![];
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(b"t");
        bytes.extend_from_slice(&0i64.to_le_bytes());
        bytes.push(0x7F);
        let err = PaxWalEntry::decode(&bytes).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("bad op"));
    }

    /// 未知值 tag → InvalidData "bad tag"（值域脏数据双路之二）。
    #[test]
    fn bad_value_tag_invalid_data() {
        let mut bytes = vec![];
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(b"t");
        bytes.extend_from_slice(&0i64.to_le_bytes());
        bytes.push(OP_INSERT);
        bytes.extend_from_slice(&1u16.to_le_bytes()); // 1 字段
        bytes.extend_from_slice(&1u16.to_le_bytes()); // 名长 1
        bytes.push(b'v');
        bytes.push(0x99); // 未知值 tag
        let err = PaxWalEntry::decode(&bytes).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("bad tag"));
    }

    /// Array 体非法 UTF-8 → InvalidData "json utf8"。
    #[test]
    fn array_body_invalid_utf8_err() {
        let mut bytes = vec![];
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(b"t");
        bytes.extend_from_slice(&0i64.to_le_bytes());
        bytes.push(OP_INSERT);
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.push(b'v');
        bytes.push(0x05); // TAG_ARRAY
        bytes.extend_from_slice(&2u32.to_le_bytes());
        bytes.extend_from_slice(&[0xFF, 0xFE]); // 非 UTF-8
        let err = PaxWalEntry::decode(&bytes).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("utf8"));
    }

    /// Array 体合法 UTF-8 但非法 JSON → InvalidData "json decode"。
    #[test]
    fn array_body_invalid_json_err() {
        let mut bytes = vec![];
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(b"t");
        bytes.extend_from_slice(&0i64.to_le_bytes());
        bytes.push(OP_INSERT);
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.push(b'v');
        bytes.push(0x05);
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.push(b'x'); // 合法 UTF-8、非法 JSON
        let err = PaxWalEntry::decode(&bytes).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("json"));
    }

    /// 截断边界矩阵：缺 op tag / 缺 key 尾字节 / 缺表名尾字节 各自 Err 不 panic。
    #[test]
    fn truncation_boundary_matrix_err() {
        let full = PaxWalEntry {
            table: "tb".into(),
            key: 9,
            op: PaxWalOp::Insert([("a".to_string(), serde_json::json!(1))]
                .into_iter()
                .collect()),
        }
        .encode();
        // 结构头 = 2(tlen) + 2(table) + 8(key) + 1(op) = 13
        assert!(full.len() > 13);
        for cut in [1, 2, 9, 10, 12, 13, 14, full.len() - 1] {
            let r = PaxWalEntry::decode(&full[..cut]);
            if cut < full.len() {
                assert!(r.is_err(), "cut={cut} 帧不完整应 Err");
            }
        }
    }

    /// STORAGE-009 回归锁：字段数 65536+ 编码钳到 u16::MAX，解码守恒 65535 不错位。
    #[test]
    fn field_count_beyond_u16_clamped() {
        let fields: HashMap<String, serde_json::Value> = (0..65_536u32)
            .map(|i| (format!("f{i}"), serde_json::json!(i)))
            .collect();
        let bytes = PaxWalEntry {
            table: "wide".into(),
            key: 1,
            op: PaxWalOp::Insert(fields),
        }
        .encode();
        let back = PaxWalEntry::decode(&bytes).expect("钳制后帧应可解码");
        match back.op {
            PaxWalOp::Insert(f) => assert_eq!(f.len(), 65_535, "钳到 u16::MAX"),
            other => panic!("{other:?}"),
        }
    }


    /// decode 分段守卫边界矩阵：pos+tlen==len 不触发 tbl 段（> 严格）、
    /// pos+8==len 不触发 key 段——错误消息分段钉死比较符语义。
    #[test]
    fn decode_guard_boundary_matrix() {
        // [tlen=4]["abcd"] 恰 6 字节：tlen 段不触发 → Err "key"（杀 `>=`/`*` 变异）
        let err = PaxWalEntry::decode(&[0x04, 0x00, b'a', b'b', b'c', b'd']).unwrap_err();
        assert!(err.to_string().contains("key"), "实际: {}", err);

        // [tlen=1]["t"][8B key] 恰 11 字节：key 段不触发 → Err "op"（杀 `>=` 变异）
        let mut bytes = vec![0x01, 0x00, b't'];
        bytes.extend_from_slice(&0i64.to_le_bytes());
        let err = PaxWalEntry::decode(&bytes).unwrap_err();
        assert!(err.to_string().contains("op"), "实际: {}", err);
    }

    /// 2 字节输入（恰含 tlen 字段）：守卫 `data.len() < 2` 不触发（len==2 时 false），
    /// 错误应来自后续 key 段（"key"）而非 tlen 守卫——钉死 `<` 严格小于语义。
    #[test]
    fn two_byte_input_errors_at_key_stage() {
        let err = PaxWalEntry::decode(&[0x00, 0x00]).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
        let msg = err.to_string();
        assert!(msg.contains("key"), "实际消息: {msg}");
        assert!(!msg.contains("tlen"), "len==2 不应命中 tlen 守卫: {msg}");
    }

    /// 空名与空串值：零长变长段不 panic 且往返守恒。
    #[test]
    fn empty_name_and_empty_string_value() {
        let e = PaxWalEntry {
            table: "t".into(),
            key: 3,
            op: PaxWalOp::Insert([
                (String::new(), serde_json::json!("")),
                ("x".to_string(), serde_json::json!("")),
            ]
            .into_iter()
            .collect()),
        };
        let back = roundtrip(e);
        match back.op {
            PaxWalOp::Insert(f) => {
                assert_eq!(f.len(), 2);
                assert_eq!(f[""], serde_json::json!(""));
                assert_eq!(f["x"], serde_json::json!(""));
            }
            other => panic!("{other:?}"),
        }
    }
}
