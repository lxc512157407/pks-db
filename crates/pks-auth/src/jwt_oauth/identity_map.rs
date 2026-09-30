//! 外部身份→本地 principal 映射注册表（__pks_identity_map 系统表 + 内存 DashMap）。

use std::collections::HashMap;
use std::sync::Arc;

use dashmap::DashMap;
use serde::{Deserialize, Serialize};

use super::SYS_IDENTITY_MAP;

// ── 内存映射注册表 ──────────────────────────────────────────────────────

/// 外部身份→本地 principal 映射条目。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IdentityMapEntry {
    pub issuer: String,
    pub subject: String,
    /// 本地 principal id（UserRegistry 用户目录权威源）
    pub principal_id: String,
    /// 空 = 默认租户（None）
    #[serde(default)]
    pub tenant_id: String,
    /// 软吊销位（即时生效，审计留痕）
    #[serde(default)]
    pub revoked: bool,
    /// 签发密迹（轮换后批量吊销追踪用，P1 生效，P0b 记录）
    #[serde(default)]
    pub kid: String,
}

/// `(issuer, subject)` → entry 内存注册表（启动加载 + 超管 DML 写穿，
/// `IdentityGroupRegistry` 同款进程级先例）。
#[derive(Default)]
pub struct IdentityMapRegistry {
    map: DashMap<(String, String), IdentityMapEntry>,
}

impl IdentityMapRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn upsert(&self, entry: IdentityMapEntry) {
        self.map
            .insert((entry.issuer.clone(), entry.subject.clone()), entry);
    }

    pub fn get(&self, issuer: &str, subject: &str) -> Option<IdentityMapEntry> {
        self.map
            .get(&(issuer.to_string(), subject.to_string()))
            .map(|r| r.clone())
    }

    /// 吊销（软删）；幂等。返回是否存在。
    pub fn revoke(&self, issuer: &str, subject: &str) -> bool {
        self.map
            .get_mut(&(issuer.to_string(), subject.to_string()))
            .map(|mut e| {
                e.revoked = true;
                true
            })
            .unwrap_or(false)
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn clear(&self) {
        self.map.clear();
    }

    /// 从 `__pks_identity_map` 系统表全量重载（builder 启动时调用；
    /// `IdentityGroupRegistry::load_from_storage` 同款权威清空再灌语义）。
    pub fn load_from_storage(
        &self,
        storage: &dyn pks_common::storage_backend::StorageBackend,
    ) -> pks_common::error::PksResult<usize> {
        use pks_common::value::CompactValue;
        self.clear();
        let rows = match storage.scan(SYS_IDENTITY_MAP) {
            Ok(rows) => rows,
            Err(e) if is_table_missing(&e) => return Ok(0),
            Err(e) => return Err(e),
        };
        let mut n = 0;
        for row in rows {
            let get = |name: &str| -> Option<String> {
                row.field_names
                    .iter()
                    .position(|f| f.as_str() == name)
                    .and_then(|i| row.values.get(i))
                    .and_then(|v| match v {
                        CompactValue::SmallStr(s) => Some(s.as_str().to_string()),
                        CompactValue::String(s) => Some(s.clone()),
                        _ => None,
                    })
            };
            let revoked = |name: &str| -> bool {
                row.field_names
                    .iter()
                    .position(|f| f.as_str() == name)
                    .and_then(|i| row.values.get(i))
                    .is_some_and(|v| matches!(v, CompactValue::Bool(true)))
            };
            match (get("issuer"), get("subject"), get("principal_id")) {
                (Some(iss), Some(sub), Some(pid))
                    if !iss.is_empty() && !sub.is_empty() && !pid.is_empty() =>
                {
                    self.upsert(IdentityMapEntry {
                        issuer: iss,
                        subject: sub,
                        principal_id: pid,
                        tenant_id: get("tenant_id").unwrap_or_default(),
                        revoked: revoked("revoked"),
                        kid: get("kid").unwrap_or_default(),
                    });
                    n += 1;
                }
                _ => tracing::warn!(key = row.key, table = "identity_map", "identity_map dirty row skipped"),
            }
        }
        Ok(n)
    }
}

/// 进程级注册表实例（认证分支与超管 DML API 共享同一份）。
pub fn global_map_registry() -> Arc<IdentityMapRegistry> {
    static REG: once_cell::sync::Lazy<Arc<IdentityMapRegistry>> =
        once_cell::sync::Lazy::new(|| Arc::new(IdentityMapRegistry::new()));
    Arc::clone(&REG)
}

// ── 系统表定义与持久化（identity_links 全套先例）────────────────────────

/// 判断错误是否表示"表/命名空间不存在"。
fn is_table_missing(e: &pks_common::error::PksError) -> bool {
    use pks_common::error::PksError;
    match e {
        PksError::TableNotFound(_) => true,
        // PaxBackend 对缺失表的 scan 报 StorageError("table X not found")。
        PksError::StorageError(msg) if msg.contains(" not found") || msg.contains("不存在") => {
            true
        }
        PksError::BitcaskEngine(inner) => {
            let msg = inner.to_string();
            msg.contains("namespace not found")
                || msg.contains("不存在")
                || (msg.contains("table ") && msg.contains(" not found"))
        }
        _ => false,
    }
}

/// `(issuer, subject)` → 稳定行 key（SipHash，identity_links 同策略）。
fn stable_pair_key(issuer: &str, subject: &str) -> i64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    format!("{issuer}\u{0}{subject}").hash(&mut h);
    (h.finish() % (i64::MAX as u64)) as i64
}

/// `__pks_identity_map` 表定义（8 字段，见设计文档 §2.1；kid/expires_at 由
/// mapping 行与 token 各自兜底——`expires_at` 列留 P1 接 IdP 无 exp 场景）。
pub fn identity_map_entity_def() -> pks_common::entity::EntityDef {
    use pks_common::entity::field::{FieldDef, FieldType};
    pks_common::entity::EntityDef {
        table_name: SYS_IDENTITY_MAP.into(),
        fields: vec![
            FieldDef {
                name: "issuer".into(),
                field_type: FieldType::String,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "subject".into(),
                field_type: FieldType::String,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "principal_id".into(),
                field_type: FieldType::String,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "tenant_id".into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
            FieldDef {
                name: "revoked".into(),
                field_type: FieldType::Bool,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "kid".into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 确保系统表存在（幂等；storage 层直建 + entity_graph 补注册，
/// `ensure_identity_links_table` 同款——不走用户 DDL 入口避免 B9 前缀拦截）。
pub fn ensure_identity_map_table(
    storage: &dyn pks_common::storage_backend::StorageBackend,
    entity_graph: &dashmap::DashMap<String, pks_common::entity::EntityDef>,
) -> pks_common::error::PksResult<()> {
    match storage.scan(SYS_IDENTITY_MAP) {
        Ok(_) => Ok(()),
        Err(e) if is_table_missing(&e) => {
            let entity = identity_map_entity_def();
            storage.create_table(&entity)?;
            entity_graph.insert(entity.table_name.clone(), entity);
            Ok(())
        }
        Err(e) => Err(e),
    }
}

/// 超管 DML：写入映射（upsert 写穿内存 + 系统表）。
///
/// 非超管直接拒绝（映射是外部身份的信任根）。
pub fn upsert_identity_mapping(
    storage: &dyn pks_common::storage_backend::StorageBackend,
    entity_graph: &dashmap::DashMap<String, pks_common::entity::EntityDef>,
    registry: &IdentityMapRegistry,
    entry: IdentityMapEntry,
) -> pks_common::error::PksResult<()> {
    require_super_admin()?;
    ensure_identity_map_table(storage, entity_graph)?;
    let values: HashMap<String, serde_json::Value> = HashMap::from([
        (
            "issuer".into(),
            serde_json::Value::String(entry.issuer.clone()),
        ),
        (
            "subject".into(),
            serde_json::Value::String(entry.subject.clone()),
        ),
        (
            "principal_id".into(),
            serde_json::Value::String(entry.principal_id.clone()),
        ),
        (
            "tenant_id".into(),
            serde_json::Value::String(entry.tenant_id.clone()),
        ),
        ("revoked".into(), serde_json::Value::Bool(entry.revoked)),
        ("kid".into(), serde_json::Value::String(entry.kid.clone())),
    ]);
    storage.insert(
        SYS_IDENTITY_MAP,
        stable_pair_key(&entry.issuer, &entry.subject),
        values,
    )?;
    registry.upsert(entry);
    Ok(())
}

/// 超管 DML：软吊销映射（内存位翻转 + 表行更新；未知映射 → NotFound）。
pub fn revoke_identity(
    storage: &dyn pks_common::storage_backend::StorageBackend,
    registry: &IdentityMapRegistry,
    issuer: &str,
    subject: &str,
) -> pks_common::error::PksResult<()> {
    require_super_admin()?;
    let entry = registry.get(issuer, subject).ok_or_else(|| {
        pks_common::error::PksError::TableNotFound(format!(
            "identity mapping not found: {issuer}/{subject}"
        ))
    })?;
    let updated = IdentityMapEntry {
        revoked: true,
        ..entry
    };
    let values: HashMap<String, serde_json::Value> = HashMap::from([
        (
            "issuer".into(),
            serde_json::Value::String(updated.issuer.clone()),
        ),
        (
            "subject".into(),
            serde_json::Value::String(updated.subject.clone()),
        ),
        (
            "principal_id".into(),
            serde_json::Value::String(updated.principal_id.clone()),
        ),
        (
            "tenant_id".into(),
            serde_json::Value::String(updated.tenant_id.clone()),
        ),
        ("revoked".into(), serde_json::Value::Bool(true)),
        ("kid".into(), serde_json::Value::String(updated.kid.clone())),
    ]);
    storage.insert(SYS_IDENTITY_MAP, stable_pair_key(issuer, subject), values)?;
    registry.revoke(issuer, subject);
    Ok(())
}

// ── Bearer token 验证主入口 ────────────────────────────────────────────

/// task-local 超管校验（DML 门；link_identity 同款语义）。
fn require_super_admin() -> pks_common::error::PksResult<()> {
    match crate::principal_context::current() {
        Some(p) if p.is_super_admin() => Ok(()),
        _ => Err(pks_common::error::PksError::PermissionDenied(
            pks_common::i18n::msg(
                "identity mapping management is super-admin only (external identities are the trust root and cannot self-attest)",
                &[],
            ),
        )),
    }
}

#[cfg(test)]
mod tests {
    use crate::jwt_oauth::identity_map::{is_table_missing, stable_pair_key};

    /// is_table_missing 判定矩阵（本副本含第四形态 BitcaskEngine 包装）：
    /// bitcask 懒建表路径下 NamespaceNotFound 经 `From<EngineError>` 包成
    /// `PksError::BitcaskEngine(Box<dyn Error>)`，靠 Display 消息识别。
    #[test]
    fn is_table_missing_matrix_incl_bitcask() {
        use pks_common::error::PksError;
        // 变体直判
        assert!(is_table_missing(&PksError::TableNotFound("t".into())));
        // StorageError 宽匹配口径（本副本单 contains(" not found")）
        assert!(is_table_missing(&PksError::StorageError(
            "table t not found".into()
        )));
        assert!(is_table_missing(&PksError::StorageError(
            "namespace not found: x".into()
        )));
        // 第四形态：BitcaskEngine 包装（NamespaceNotFound 的 Display）
        let engine_err = std::io::Error::other("namespace not found: __pks_identity_map");
        assert!(is_table_missing(&PksError::BitcaskEngine(Box::new(engine_err))));
        // 中文形态
        assert!(is_table_missing(&PksError::StorageError("表 t 不存在".into())));
        // 非缺表错误
        assert!(!is_table_missing(&PksError::StorageError("disk full".into())));
        assert!(!is_table_missing(&PksError::ValidationError("v".into())));
        // BitcaskEngine 包装的非缺表错误（如 IO）→ false
        let io_err = std::io::Error::other("IO: permission denied");
        assert!(!is_table_missing(&PksError::BitcaskEngine(Box::new(io_err))));
    }

    /// stable_pair_key：确定性 + 不同 (issuer, subject) 不碰撞。
    #[test]
    fn stable_pair_key_deterministic_and_distinct() {
        assert_eq!(
            stable_pair_key("iss-a", "sub-1"),
            stable_pair_key("iss-a", "sub-1")
        );
        assert_ne!(
            stable_pair_key("iss-a", "sub-1"),
            stable_pair_key("iss-a", "sub-2")
        );
        assert_ne!(
            stable_pair_key("iss-a", "sub-1"),
            stable_pair_key("iss-b", "sub-1")
        );
    }

    /// 变异杀手（2026-09-26，mutants 出账 load_from_storage 22 幸存者）：
    /// 三面钉死——①表缺失 Ok(0) 空注册表；②脏数据行（空 issuer/缺列）跳过
    /// 不入册、计数不虚增；③合法行全字段入册（含 tenant_id/revoked 位）。
    /// 任一分支条件翻转/字段提取错位都会打破。
    #[test]
    fn load_from_storage_three_faces() {
        use crate::jwt_oauth::SYS_IDENTITY_MAP;
        use pks_common::entity::EntityDef;
        use pks_common::storage_backend::StorageBackend;
        use pks_common::value::{CompactValue, Row};
        use std::collections::HashMap;
        use std::sync::{Arc, RwLock};

        /// 最小 MemStorage：只实现 load_from_storage 走到的面（scan），
        /// 其余走 trait 默认或 unreachable（identity_group 测试同款裁剪）。
        struct MemStorage {
            tables: RwLock<HashMap<String, Vec<Row>>>,
        }
        impl MemStorage {
            fn new() -> Self {
                MemStorage { tables: RwLock::new(HashMap::new()) }
            }
            fn put_row(&self, table: &str, key: i64, cols: &[(&str, CompactValue)]) {
                let names: Arc<Vec<String>> =
                    Arc::new(cols.iter().map(|(n, _)| n.to_string()).collect());
                let values: smallvec::SmallVec<[CompactValue; 8]> =
                    cols.iter().map(|(_, v)| v.clone()).collect();
                self.tables
                    .write()
                    .unwrap()
                    .entry(table.to_string())
                    .or_default()
                    .push(Row { key, field_names: names, values ,
 system_values: std::collections::HashMap::new(),
 });
            }
        }
        impl StorageBackend for MemStorage {
            fn as_any(&self) -> &dyn std::any::Any { self }
            fn open(&self, _: &std::path::Path) -> pks_common::error::PksResult<()> { Ok(()) }
            fn create_table(&self, e: &EntityDef) -> pks_common::error::PksResult<()> {
                self.tables.write().unwrap().entry(e.table_name.clone()).or_default();
                Ok(())
            }
            fn scan(&self, table: &str) -> pks_common::error::PksResult<Vec<Row>> {
                match self.tables.read().unwrap().get(table) {
                    Some(rows) => Ok(rows.clone()),
                    None => Err(pks_common::error::PksError::StorageError(format!(
                        "table {table} not found"
                    ))),
                }
            }
            fn drop_table(&self, _: &str) -> pks_common::error::PksResult<()> { unreachable!() }
            fn insert_binary(&self, _: &str, _: i64, _: &[CompactValue]) -> pks_common::error::PksResult<()> { unreachable!() }
            fn get_raw(&self, _: &str, _: i64) -> pks_common::error::PksResult<Option<Arc<Vec<u8>>>> { unreachable!() }
            fn get(&self, _: &str, _: i64) -> pks_common::error::PksResult<Option<Arc<Row>>> { unreachable!() }
            fn update_binary(&self, _: &str, _: i64, _: &[CompactValue]) -> pks_common::error::PksResult<()> { unreachable!() }
            fn update(&self, _: &str, _: i64, _: HashMap<String, serde_json::Value>) -> pks_common::error::PksResult<()> { unreachable!() }
            fn update_atomic(&self, _: &str, _: i64, _: &HashMap<String, serde_json::Value>) -> pks_common::error::PksResult<()> { unreachable!() }
            fn delete_binary(&self, _: &str, _: i64) -> pks_common::error::PksResult<()> { unreachable!() }
            fn scan_raw(&self, _: &str) -> pks_common::error::PksResult<Vec<(i64, Vec<u8>)>> { unreachable!() }
            fn scan_projected(&self, _: &str, _: &[String]) -> pks_common::error::PksResult<Vec<Row>> { unreachable!() }
            fn scan_filtered(&self, _: &str, _: &HashMap<String, serde_json::Value>) -> pks_common::error::PksResult<Vec<Row>> { unreachable!() }
            fn scan_range(&self, _: &str, _: i64, _: i64) -> pks_common::error::PksResult<Vec<Row>> { unreachable!() }
            fn count(&self, _: &str) -> pks_common::error::PksResult<u64> { unreachable!() }
            fn flush(&self) -> pks_common::error::PksResult<()> { unreachable!() }
            fn begin(&self, _: &str) -> pks_common::error::PksResult<pks_common::transaction::Transaction> { unreachable!() }
            fn commit(&self, _: &str) -> pks_common::error::PksResult<()> { unreachable!() }
            fn rollback(&self, _: &str) -> pks_common::error::PksResult<()> { unreachable!() }
        }
        fn s(v: &str) -> CompactValue {
            CompactValue::SmallStr(pks_common::value::SmallStr::new(v).expect("短串必在 SmallStr 域"))
        }

        // ① 表缺失 → Ok(0)
        let reg = super::IdentityMapRegistry::new();
        let st = MemStorage::new();
        assert_eq!(reg.load_from_storage(&st).unwrap(), 0, "缺表首部署 Ok(0)");

        // ②③ 建表 + 三行合法 + 三行脏
        let st2 = MemStorage::new();
        st2.create_table(&EntityDef { table_name: SYS_IDENTITY_MAP.into(), ..Default::default() }).unwrap();
        st2.put_row(SYS_IDENTITY_MAP, 1, &[
            ("issuer", s("iss-a")), ("subject", s("sub-1")),
            ("principal_id", s("pid-1")), ("tenant_id", s("t1")),
            ("revoked", CompactValue::Bool(false)), ("kid", s("k1")),
        ]);
        st2.put_row(SYS_IDENTITY_MAP, 2, &[
            ("issuer", s("iss-a")), ("subject", s("sub-2")),
            ("principal_id", s("pid-2")),
        ]);
        st2.put_row(SYS_IDENTITY_MAP, 3, &[
            ("issuer", s("iss-b")), ("subject", s("sub-3")),
            ("principal_id", s("pid-3")), ("revoked", CompactValue::Bool(true)),
        ]);
        // 脏行 ×3：空 issuer / 缺 principal_id / 全空
        st2.put_row(SYS_IDENTITY_MAP, 4, &[
            ("issuer", s("")), ("subject", s("s")), ("principal_id", s("p")),
        ]);
        st2.put_row(SYS_IDENTITY_MAP, 5, &[
            ("issuer", s("iss-c")), ("subject", s("sub-5")),
        ]);
        st2.put_row(SYS_IDENTITY_MAP, 6, &[]);

        let n = reg.load_from_storage(&st2).unwrap();
        assert_eq!(n, 3, "三行合法入册，三行脏跳过");
        // get 命中含可选字段默认值（tenant_id 空、revoked false、kid 空）
        let e1 = reg.get("iss-a", "sub-1").expect("行1");
        assert_eq!(e1.principal_id, "pid-1");
        assert_eq!(e1.tenant_id, "t1");
        assert!(!e1.revoked);
        assert_eq!(e1.kid, "k1");
        // 行2：可选列缺省 → 默认值（字段提取错位即炸）
        let e2 = reg.get("iss-a", "sub-2").expect("行2");
        assert_eq!(e2.principal_id, "pid-2");
        assert_eq!(e2.tenant_id, "");
        assert_eq!(e2.kid, "");
        // 行3：revoked=true 位保真（软吊销语义）
        let e3 = reg.get("iss-b", "sub-3").expect("行3");
        assert!(e3.revoked, "revoked 位必须保真");
        // 脏行不入册
        assert!(reg.get("", "s").is_none(), "空 issuer 脏行不入册");
        assert!(reg.get("iss-c", "sub-5").is_none(), "缺 principal_id 脏行不入册");
    }
}

#[cfg(test)]
mod registry_killer2 {
    use super::*;

    /// 补刀（2026-09-26）：len/is_empty/clear/stable_pair_key 边界。
    #[test]
    fn killer_registry_size_accessors() {
        let reg = IdentityMapRegistry::new();
        assert!(reg.is_empty(), "新建空");
        assert_eq!(reg.len(), 0);
        reg.upsert(IdentityMapEntry {
            issuer: "i".into(), subject: "s".into(), principal_id: "p".into(),
            tenant_id: String::new(), revoked: false, kid: String::new(),
        });
        assert_eq!(reg.len(), 1);
        assert!(!reg.is_empty());
        // upsert 同键覆盖不涨
        reg.upsert(IdentityMapEntry {
            issuer: "i".into(), subject: "s".into(), principal_id: "p2".into(),
            tenant_id: String::new(), revoked: false, kid: String::new(),
        });
        assert_eq!(reg.len(), 1, "同 (issuer,subject) 覆盖");
        assert_eq!(reg.get("i", "s").unwrap().principal_id, "p2");
        reg.clear();
        assert!(reg.is_empty(), "clear 后空");
        assert_eq!(reg.len(), 0);
    }
}

#[cfg(test)]
mod stable_key_killer {
    use super::*;

    /// 补刀（2026-09-26）：stable_pair_key 除法取模路径——同对哈希不越 i64::MAX。
    #[test]
    fn killer_stable_pair_key_domain() {
        let k = stable_pair_key("issuer-x", "subject-y");
        assert!(k > 0 && k < i64::MAX, "落在正 i64 域: {k}");
        // 同参稳定
        assert_eq!(k, stable_pair_key("issuer-x", "subject-y"));
    }
}
