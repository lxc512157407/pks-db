use super::*;
/// 引用单个列名（不含 `.`），用于 ORDER BY 子句。
///
/// 与 `quote_ident` 不同，本函数**不**按 `.` 拆分——列名（如 CSV 表头 `first.name`）
/// 必须作为单个标识符整体引用，否则会被误判为 schema.table。双引号包裹，内嵌双引号转义为 `""`。
pub(crate) fn quote_col(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// 从 FieldMapping 规则构建 EntityDef（目标表 schema）。
///
/// 当 `copy_cancellable` 带非空 mappings 调用时，目标表结构由映射规则决定：
/// - 列名 = `target_field`
/// - 类型 = `target_type`（FieldMapping 中声明的目标类型）
/// - 主键/可空 = 保守默认（false/true），等待后续 DDL 调整
///
/// 这与 `infer_entity_from_external`（源 schema 直通）互斥，由调用方二选一。
pub(crate) fn build_entity_from_mappings(
    pks_table: &str,
    mappings: &[crate::datafusion::mapping_engine::FieldMapping],
) -> crate::entity::EntityDef {
    use crate::entity::field::FieldDef;
    let fields: Vec<FieldDef> = mappings
        .iter()
        .map(|m| FieldDef {
            name: m.target_field.clone(),
            field_type: m.target_type.clone(),
            primary_key: false,
            nullable: true,
            ..Default::default()
        })
        .collect();
    crate::entity::EntityDef {
        table_name: pks_table.to_string(),
        fields,
        ..Default::default()
    }
}

/// RecordBatch → Vec<HashMap<String, Value>>（与 StorageBackend::insert_many 兼容）。
pub(crate) fn record_batches_to_rows_map(batches: &[RecordBatch]) -> Vec<HashMap<String, serde_json::Value>> {
    let json_rows = arrow_conv::record_batches_to_rows(batches);
    json_rows
        .into_iter()
        .filter_map(|v| match v {
            serde_json::Value::Object(map) => Some(map.into_iter().collect::<HashMap<_, _>>()),
            _ => None,
        })
        .collect()
}

// ===== §十 性能调优辅助函数 =====

/// 固定的加密 master key（16 字节 SM4 key）。
/// 生产环境应从配置/密钥管理服务获取；此处用固定值保证开箱即用。
/// §十 数据加密：SM4-CBC 密钥/IV（仅在 crypto-gm feature 下编译）。
#[cfg(feature = "crypto-gm")]
pub(crate) const PERF_ENCRYPT_KEY: [u8; 16] = *b"PKSMIGSM4KEY0001";
/// CBC IV（固定值；实际安全依赖 key 保密性，迁移加密是可选附加层）。
#[cfg(feature = "crypto-gm")]
pub(crate) const PERF_ENCRYPT_IV: [u8; 16] = *b"PKSMIGIV00000000";

/// §十 数据加密：对每行的 String 值做 SM4-CBC 加密，原地替换为密文（base64 编码）。
///
/// 仅加密 String 类型值，数值/布尔/Null 保持不变（避免破坏索引/排序）。
/// 密文以 `enc:` 前缀标记，便于解密时识别。
#[cfg(feature = "crypto-gm")]
pub(crate) fn encrypt_rows(rows: &mut [(i64, HashMap<String, serde_json::Value>)]) {
    use base64::{Engine as _, engine::general_purpose};
    let cipher = pks_crypto::crypto::Sm4Cipher::new(&PERF_ENCRYPT_KEY);
    for (_, vals) in rows.iter_mut() {
        for v in vals.values_mut() {
            if let Some(s) = v.as_str() {
                if s.is_empty() || s.starts_with("enc:") {
                    continue; // 空串或已加密则跳过（幂等）
                }
                let ciphertext = cipher.encrypt_cbc(&PERF_ENCRYPT_IV, s.as_bytes());
                let b64 = general_purpose::STANDARD.encode(&ciphertext);
                *v = serde_json::json!(format!("enc:{b64}"));
            }
        }
    }
}

/// §十 校验和：计算本批数据的 CRC32（用于写入完整性验证）。
///
/// 逐行逐字段序列化后输入 crc32fast::Hasher，返回最终 CRC32 值。
pub(crate) fn compute_batch_crc(rows: &[(i64, HashMap<String, serde_json::Value>)]) -> u32 {
    let mut hasher = crc32fast::Hasher::new();
    for (key, vals) in rows {
        hasher.update(&key.to_le_bytes());
        // 按 key 排序保证跨实例一致性
        let mut keys: Vec<&String> = vals.keys().collect();
        keys.sort();
        for k in keys {
            hasher.update(k.as_bytes());
            let v = &vals[k];
            let v_str = serde_json::to_string(v).unwrap_or_default();
            hasher.update(v_str.as_bytes());
        }
    }
    hasher.finalize()
}

// ===== Phase 1-4: __foreign_tables 系统表持久化 =====
// 用于持久化外部表本地化进度（与 PksSessionContext::foreign_tables DashMap 互补）。

