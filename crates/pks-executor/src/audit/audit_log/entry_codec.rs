use super::*;
/// 把 AuditEntryWithKey 转成 (key, Vec<CompactValue>)，字段顺序与
/// [`audit_table::audit_log_entity_def`] 一致（id 在首位，值 = 存储 key）。
pub(crate) fn entry_to_row_values(item: AuditEntryWithKey) -> (i64, Vec<CompactValue>) {
    let AuditEntryWithKey { key, entry } = item;
    let filters = entry.filters;
    let extend = entry.extend.unwrap_or(Value::Null);
    let old_value = entry.old_value.unwrap_or(Value::Null);
    let new_value = entry.new_value.unwrap_or(Value::Null);
    let values = vec![
        // id 字段（= 存储 key）
        CompactValue::I64(key),
        CompactValue::from_json_value(Value::String(entry.timestamp)),
        CompactValue::from_json_value(Value::String(entry.agent_id)),
        CompactValue::from_json_value(Value::String(entry.operation)),
        CompactValue::from_json_value(Value::String(entry.table)),
        CompactValue::from_json_value(filters),
        CompactValue::from_json_value(Value::String(entry.result)),
        CompactValue::from_json_value(Value::Number(entry.rows_affected.into())),
        match entry.trace_id {
            Some(s) => CompactValue::from_json_value(Value::String(s)),
            None => CompactValue::Null,
        },
        match entry.ip {
            Some(s) => CompactValue::from_json_value(Value::String(s)),
            None => CompactValue::Null,
        },
        CompactValue::from_json_value(extend),
        CompactValue::from_json_value(old_value),
        CompactValue::from_json_value(new_value),
        CompactValue::from_json_value(Value::String(entry.record_type)),
        match entry.prev_hash {
            Some(s) => CompactValue::from_json_value(Value::String(s)),
            None => CompactValue::Null,
        },
    ];
    (key, values)
}

/// 从一行 Row（已含字段名）还原 AuditEntry。
pub(crate) fn row_to_entry(row: Row) -> Option<AuditEntry> {
    let names = row.field_names;
    let vals = row.values;
    let get = |name: &str| -> Option<&CompactValue> {
        names
            .iter()
            .position(|n| n == name)
            .and_then(|i| vals.get(i))
    };
    let timestamp = get(fields::TIMESTAMP)?.as_str()?.to_string();
    let agent_id = get(fields::AGENT_ID)?.as_str()?.to_string();
    let operation = get(fields::OPERATION)?.as_str()?.to_string();
    let table = get(fields::TABLE)?.as_str()?.to_string();
    // plan41.1 R16 修复：filters/extend/old_value/new_value 为对象/数组时，
    // entry_to_row_values 经 CompactValue::from_json_value 写入、to_json_value
    // 读回会退化为 JSON 字符串（"{}"）——哈希链对合法写入的数据必报断裂
    // （SM3 对 serde 序列化形态敏感）。读回时把字符串形态的 JSON 还原为结构化
    // 值；非 JSON 字符串保持原样。
    let json_from_compact = |v: &crate::storage::pks_backend::CompactValue| -> Value {
        match v.to_json_value() {
            Value::String(s) => serde_json::from_str(&s).unwrap_or(Value::String(s)),
            other => other,
        }
    };
    let filters = get(fields::FILTERS)
        .map(json_from_compact)
        .unwrap_or(Value::Null);
    let result = get(fields::RESULT)?.as_str()?.to_string();
    let rows_affected = get(fields::ROWS_AFFECTED)
        .and_then(|v| v.as_i64())
        .unwrap_or(0) as u64;
    let trace_id = get(fields::TRACE_ID).and_then(|v| {
        if v.is_null() {
            None
        } else {
            v.as_str().map(|s| s.to_string())
        }
    });
    let ip = get(fields::IP).and_then(|v| {
        if v.is_null() {
            None
        } else {
            v.as_str().map(|s| s.to_string())
        }
    });
    let extend = get(fields::EXTEND).and_then(|v| {
        if v.is_null() {
            None
        } else {
            let val = json_from_compact(v);
            if val.is_null() { None } else { Some(val) }
        }
    });
    // 向后兼容：旧数据无 old_value/new_value 字段，默认视为 None
    let old_value = get(fields::OLD_VALUE).and_then(|v| {
        if v.is_null() {
            None
        } else {
            Some(json_from_compact(v))
        }
    });
    let new_value = get(fields::NEW_VALUE).and_then(|v| {
        if v.is_null() {
            None
        } else {
            Some(json_from_compact(v))
        }
    });
    // 向后兼容：旧数据无 record_type 字段，默认视为 "audit"
    let record_type = get(fields::RECORD_TYPE)
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .unwrap_or_else(|| "audit".into());
    // 向后兼容：旧数据无 prev_hash 字段，默认视为 None（迁移期）
    let prev_hash = get(fields::PREV_HASH).and_then(|v| {
        if v.is_null() {
            None
        } else {
            v.as_str().map(|s| s.to_string())
        }
    });
    Some(AuditEntry {
        timestamp,
        agent_id,
        operation,
        table,
        filters,
        result,
        rows_affected,
        trace_id,
        ip,
        extend,
        record_type,
        old_value,
        new_value,
        prev_hash,
    })
}

/// 取一行中某字符串字段的值。
pub(crate) fn row_field_str<'a>(row: &'a Row, name: &str) -> Option<&'a str> {
    let idx = row.field_names.iter().position(|n| n == name)?;
    row.values.get(idx).and_then(|v| v.as_str())
}

// ── SM3 哈希链辅助函数 ────────────────────────────────────────────────

/// 把 [u8;32] 转成小写 hex 字符串。
pub(crate) fn bytes32_to_hex(bytes: &[u8; 32]) -> String {
    let mut s = String::with_capacity(64);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(s, "{:02x}", b);
    }
    s
}

/// 把 hex 字符串转回 [u8;32]。长度/字符非法返回 Err。
pub(crate) fn hex_to_bytes32(hex: &str) -> Result<[u8; 32], ()> {
    if hex.len() != 64 {
        return Err(());
    }
    let mut out = [0u8; 32];
    let bytes = hex.as_bytes();
    for i in 0..32 {
        let hi = hex_nibble(bytes[i * 2])?;
        let lo = hex_nibble(bytes[i * 2 + 1])?;
        out[i] = (hi << 4) | lo;
    }
    Ok(out)
}

pub(crate) fn hex_nibble(c: u8) -> Result<u8, ()> {
    match c {
        b'0'..=b'9' => Ok(c - b'0'),
        b'a'..=b'f' => Ok(c - b'a' + 10),
        b'A'..=b'F' => Ok(c - b'A' + 10),
        _ => Err(()),
    }
}

/// 计算一条审计记录的链式哈希：`SM3(prev_hash || canonical(entry_without_prev_hash))`。
///
/// canonical 序列化：用 serde_json 把 entry（prev_hash 置 None 后）序列成确定性 JSON。
/// 这保证：① 同一条目在任何节点算出同样的 hash；② 篡改任何字段 → hash 变 → 链断。
pub(crate) fn compute_entry_hash(prev: &[u8; 32], entry: &AuditEntry) -> [u8; 32] {
    // 临时克隆，置 None 避免自引用（prev_hash 不参与自己的哈希）
    let mut canonical = entry.clone();
    canonical.prev_hash = None;
    let json = serde_json::to_vec(&canonical).unwrap_or_default();
    let mut buf = Vec::with_capacity(32 + json.len());
    buf.extend_from_slice(prev);
    buf.extend_from_slice(&json);
    // crypto-gm 启用用 SM3（国密合规），关闭降级 SHA-256（同为 32 字节摘要）。
    #[cfg(feature = "crypto-gm")]
    {
        crate::crypto::sm3::Sm3Hash::hash(&buf)
    }
    #[cfg(not(feature = "crypto-gm"))]
    {
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        hasher.update(&buf);
        hasher.finalize().into()
    }
}

/// 生成 RFC 3339 / ISO 8601 UTC 时间戳（纯算术，不依赖 chrono）。
pub(crate) fn make_timestamp() -> String {
    let dur = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let secs = dur.as_secs();
    let millis = dur.subsec_millis();
    let (year, month, day, hour, minute, second) = crate::audit::audit_log_helpers::unix_to_utc(secs);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        year, month, day, hour, minute, second, millis
    )
}

// ── retention GC 辅助函数 ─────────────────────────────────────────────

/// 计算保留期截止时间戳（now - retention_days），ISO 8601 UTC 格式。
///
/// 审计 timestamp 是定宽 ISO 8601（`YYYY-MM-DDTHH:MM:SS.mmmZ`），字典序 = 时间序，
/// 故用字符串比较即可判断是否超期：`timestamp < cutoff` → 超期。
pub(crate) fn make_cutoff_timestamp(retention_days: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let cutoff_secs = now.as_secs().saturating_sub(retention_days * 86400);
    let (year, month, day, hour, minute, second) =
        crate::audit::audit_log_helpers::unix_to_utc(cutoff_secs);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.000Z",
        year, month, day, hour, minute, second
    )
}

/// 构建 WORM 归档文件路径：`{archive_dir}/audit_{YYYYMMDD_HHMMSS}.jsonl`。
pub(crate) fn build_archive_path(archive_dir: &str) -> PathBuf {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let (year, month, day, hour, minute, second) =
        crate::audit::audit_log_helpers::unix_to_utc(now.as_secs());
    let filename = format!(
        "audit_{:04}{:02}{:02}_{:02}{:02}{:02}.jsonl",
        year, month, day, hour, minute, second
    );
    PathBuf::from(archive_dir).join(filename)
}

/// 持久化 head_hash 到 `{archive_dir}/.chain_head`（原子写入 + fsync）。
pub(crate) fn persist_head_hash(archive_dir: &str, hash: &[u8; 32]) -> PksResult<()> {
    let path = PathBuf::from(archive_dir).join(".chain_head");
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let hex = bytes32_to_hex(hash);
    crate::storage::io_util::pks_atomic_write(&path, hex.as_bytes())
        .map_err(|e| crate::error::PksError::Internal(format!("failed to persist .chain_head: {e}")))
}

/// 从 `{archive_dir}/.chain_head` 恢复 head_hash（无文件返回全零）。
pub(crate) fn load_head_hash(archive_dir: &str) -> [u8; 32] {
    let path = PathBuf::from(archive_dir).join(".chain_head");
    match std::fs::read_to_string(&path) {
        Ok(hex) => hex_to_bytes32(hex.trim()).unwrap_or([0u8; 32]),
        Err(_) => [0u8; 32],
    }
}

// D1：生产路径审计管理器已实例化（DsqpExecutor.audit_manager，消除多实例审计串扰）。
// 下列全局 free fn 保留为**测试兼容 shim**（委托静态降级 AuditLogManager），仅供遗留
// 单实例测试使用；生产代码已全部改走 `self.{executor.}audit_manager.<method>()`。
//
// 🟠-17.20 修复：加 `#[cfg(test)]` 门控——原先未门控，发布二进制含完整
// AuditLogManager 全局实例（Arc/AtomicI64/Mutex/channel 基础设施），且自由函数
// `audit()` 静默丢弃审计记录（`let _ = ...`），若意外调入生产路径则审计数据丢失。
