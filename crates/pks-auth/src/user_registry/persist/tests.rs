use super::*;

use crate::rbac::RoleRegistry;

use pks_common::entity::EntityDef;

use pks_common::storage_backend::StorageBackend;

use pks_common::value::{CompactValue, Row};

use smallvec::SmallVec;

use std::collections::HashMap;

use std::sync::{Arc, RwLock};



/// 真·内存存储桩：HashMap 存表，scan/insert/delete/get 全真实工作——

/// ensure→write→scan 往返在无 PaxBackend 依赖（破环#13）下端到端可测。

struct MemStorage {

    tables: RwLock<HashMap<String, HashMap<i64, Row>>>,

}



impl MemStorage {

    fn new() -> Self {

        Self {

            tables: RwLock::new(HashMap::new()),

        }

    }



    fn row_count(&self, table: &str) -> usize {

        self.tables

            .read()

            .unwrap()

            .get(table)

            .map(|m| m.len())

            .unwrap_or(0)

    }

}



fn json_to_compact(v: &serde_json::Value) -> CompactValue {

    CompactValue::from_json_value(v.clone())

}



impl StorageBackend for MemStorage {

    fn as_any(&self) -> &dyn std::any::Any {

        self

    }

    fn open(&self, _: &std::path::Path) -> pks_common::error::PksResult<()> {

        Ok(())

    }

    fn create_table(&self, entity: &EntityDef) -> pks_common::error::PksResult<()> {

        self.tables

            .write()

            .unwrap()

            .entry(entity.table_name.clone())

            .or_default();

        Ok(())

    }

    fn drop_table(&self, table: &str) -> pks_common::error::PksResult<()> {

        self.tables.write().unwrap().remove(table);

        Ok(())

    }

    fn insert(

        &self,

        table: &str,

        key: i64,

        values: HashMap<String, serde_json::Value>,

    ) -> pks_common::error::PksResult<()> {

        let mut names: Vec<String> = values.keys().cloned().collect();

        names.sort();

        let row = Row {

            key,

            field_names: Arc::new(names.clone()),

            values: names

                .iter()

                .map(|n| json_to_compact(&values[n]))

                .collect::<SmallVec<[CompactValue; 8]>>(),

        };

        self.tables

            .write()

            .unwrap()

            .entry(table.to_string())

            .or_default()

            .insert(key, row);

        Ok(())

    }

    fn get(

        &self,

        table: &str,

        key: i64,

    ) -> pks_common::error::PksResult<Option<Arc<Row>>> {

        Ok(self

            .tables

            .read()

            .unwrap()

            .get(table)

            .and_then(|m| m.get(&key))

            .map(|r| Arc::new(r.clone())))

    }

    fn delete(&self, table: &str, key: i64) -> pks_common::error::PksResult<()> {

        self.tables

            .write()

            .unwrap()

            .get_mut(table)

            .map(|m| m.remove(&key).map(|_| ()));

        Ok(())

    }

    fn scan(&self, table: &str) -> pks_common::error::PksResult<Vec<Row>> {

        match self.tables.read().unwrap().get(table) {

            Some(m) => Ok(m.values().cloned().collect()),

            None => Err(pks_common::error::PksError::StorageError(format!(

                "table {table} not found"

            ))),

        }

    }

    fn delete_binary(&self, _: &str, _: i64) -> pks_common::error::PksResult<()> { unreachable!() }

    // 其余方法本测试路径不触达

    fn insert_binary(&self, _: &str, _: i64, _: &[CompactValue]) -> pks_common::error::PksResult<()> { unreachable!() }

    fn get_raw(&self, _: &str, _: i64) -> pks_common::error::PksResult<Option<Arc<Vec<u8>>>> { unreachable!() }

    fn update_binary(&self, _: &str, _: i64, _: &[CompactValue]) -> pks_common::error::PksResult<()> { unreachable!() }

    fn update(&self, _: &str, _: i64, _: HashMap<String, serde_json::Value>) -> pks_common::error::PksResult<()> { unreachable!() }

    fn update_atomic(&self, _: &str, _: i64, _: &HashMap<String, serde_json::Value>) -> pks_common::error::PksResult<()> { unreachable!() }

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



fn entry(uid: &str) -> super::super::UserEntry {

    super::super::UserEntry {

        user_id: uid.into(),

        kind: "human".into(),

        roles: vec!["read_only".into()],

        enabled: true,

        tenant_id: String::new(),

        created_at: 100,

    }

}



// === ensure_user_tables ===



#[test]

fn ensure_creates_three_tables_then_idempotent() {

    let st = MemStorage::new();

    let graph = dashmap::DashMap::new();

    ensure_user_tables(&st, &graph).unwrap();

    assert_eq!(graph.len(), 3, "三系统表注册进 entity_graph");

    assert!(graph.contains_key(SYS_USERS));

    assert!(graph.contains_key(SYS_CREDENTIALS));

    assert!(graph.contains_key(SYS_ROLES));



    // 二跑：scan Ok 分支 → 不重建不重复注册

    graph.clear();

    ensure_user_tables(&st, &graph).unwrap();

    assert!(graph.is_empty(), "已存在的表走 Ok 分支不注册");

}



// === write → scan 往返 ===



#[test]

fn user_row_roundtrip_via_scan_registry_data() {

    let st = MemStorage::new();

    let graph = dashmap::DashMap::new();

    ensure_user_tables(&st, &graph).unwrap();



    write_user_row(&st, &entry("alice")).unwrap();

    write_user_row(&st, &entry("bob")).unwrap();

    assert_eq!(st.row_count(SYS_USERS), 2);



    let data = scan_registry_data(&st).unwrap();

    assert_eq!(data.users.len(), 2);

    let alice = data.users.get("alice").unwrap();

    assert_eq!(alice.kind, "human");

    assert_eq!(alice.roles, vec!["read_only".to_string()]);

    assert!(alice.enabled);

    assert_eq!(alice.created_at, 100);

}



#[test]

fn scan_skips_dirty_rows() {

    let st = MemStorage::new();

    let graph = dashmap::DashMap::new();

    ensure_user_tables(&st, &graph).unwrap();

    write_user_row(&st, &entry("good")).unwrap();



    // 手工注入缺 user_id 的脏行

    st.insert(SYS_USERS, 999, HashMap::from([("kind".into(), serde_json::json!("x"))]))

        .unwrap();



    let data = scan_registry_data(&st).unwrap();

    assert_eq!(data.users.len(), 1, "脏行跳过不阻断");

    assert!(data.users.contains_key("good"));

}



// === 凭证生命周期 ===



#[test]

fn api_key_credential_create_and_index() {

    let st = MemStorage::new();

    let graph = dashmap::DashMap::new();

    ensure_user_tables(&st, &graph).unwrap();



    let (cred_id, plaintext) = create_api_key_credential(&st, "alice", 0).unwrap();

    assert!(plaintext.starts_with("pksk_"), "明文 pksk_ 前缀：{plaintext}");

    assert!(!cred_id.is_empty());



    // 落行可扫回，api_key 进索引

    let data = scan_registry_data(&st).unwrap();

    assert_eq!(data.credentials.len(), 1);

    let cred = data.credentials.values().next().unwrap();

    assert_eq!(cred.user_id, "alice");

    assert_eq!(cred.kind, "api_key");

    assert!(data.api_key_index.contains_key(&cred.key_hash));



    // 明文哈希可验证（credential_hash 一致性）

    let expect_hash =

        hex::encode(crate::user_registry::credential_hash(plaintext.as_bytes()));

    assert_eq!(cred.key_hash, expect_hash);

}



#[test]

fn password_credential_and_delete_chain() {

    let st = MemStorage::new();

    let graph = dashmap::DashMap::new();

    ensure_user_tables(&st, &graph).unwrap();



    write_user_row(&st, &entry("carol")).unwrap();

    let c1 = create_password_credential(&st, "carol", "pw-one", 0).unwrap();

    let (c2, _) = create_api_key_credential(&st, "carol", 0).unwrap();

    assert_eq!(st.row_count(SYS_CREDENTIALS), 2);

    let _ = (&c1, &c2);



    // 删用户连带删全部凭证

    let n = delete_user_rows(&st, "carol").unwrap();

    assert_eq!(n, 2, "两个凭证连带删除");

    assert_eq!(st.row_count(SYS_USERS), 0, "用户行删除");

    assert_eq!(st.row_count(SYS_CREDENTIALS), 0);

}



#[test]

fn direct_credential_write_and_delete() {

    let st = MemStorage::new();

    let graph = dashmap::DashMap::new();

    ensure_user_tables(&st, &graph).unwrap();



    let entry = super::super::CredentialEntry {

        cred_id: "c-direct".into(),

        user_id: "dave".into(),

        kind: "api_key".into(),

        key_hash: "abc123".into(),

        expires_at: 0,

        created_at: 1,

    };

    write_credential_row_direct(&st, &entry).unwrap();

    assert_eq!(st.row_count(SYS_CREDENTIALS), 1);



    delete_credential_row(&st, "c-direct").unwrap();

    assert_eq!(st.row_count(SYS_CREDENTIALS), 0);

    delete_credential_row(&st, "c-direct").unwrap(); // 幂等

}



// === 自定义角色持久化 + 重启回灌 ===



fn custom_role(name: &str) -> crate::rbac::Role {

    crate::rbac::Role {

        name: name.into(),

        permissions: vec![],

        is_builtin: false,

    }

}



#[test]

fn custom_role_persist_and_reload() {

    let st = MemStorage::new();

    let graph = dashmap::DashMap::new();

    ensure_user_tables(&st, &graph).unwrap();



    // builtin 拒写

    let builtin = crate::rbac::Role::builtin_roles()[0].clone();

    assert!(matches!(

        write_role_row(&st, &builtin),

        Err(pks_common::error::PksError::PermissionDenied(_))

    ));



    // 写两个自定义角色（其一带权限）

    let mut r1 = custom_role("auditor");

    r1.permissions.push(crate::rbac::Permission {

        privilege: crate::rbac::Privilege::Select,

        resource: crate::rbac::Resource::Table("t".into()),

        grantable: true,

    });

    write_role_row(&st, &r1).unwrap();

    write_role_row(&st, &custom_role("writer")).unwrap();



    // 存量快照塞一行 builtin 旧数据（代码为准，回灌应跳过）

    st.insert(

        SYS_ROLES,

        42,

        HashMap::from([

            ("role_name".into(), serde_json::json!("stale_builtin")),

            (

                "role_json".into(),

                serde_json::json!(serde_json::to_string(&builtin).unwrap()),

            ),

            ("is_builtin".into(), serde_json::json!(true)),

            ("created_at".into(), serde_json::json!(0)),

        ]),

    )

    .unwrap();



    // 回灌：2 个自定义加载，builtin/stale 跳过

    let reg = RoleRegistry::default();

    let before = reg.len();

    let n = load_custom_roles_into(&reg, &st).unwrap();

    assert_eq!(n, 2);

    assert_eq!(

        reg.get("auditor").unwrap().permissions.len(),

        1,

        "权限随角色还原"

    );

    assert!(reg.get("writer").is_some());

    assert_eq!(reg.len(), before + 2);

}



#[test]

fn role_delete_builtin_rejected_and_custom_idempotent() {

    let st = MemStorage::new();

    let graph = dashmap::DashMap::new();

    ensure_user_tables(&st, &graph).unwrap();



    let builtin_name = crate::rbac::Role::builtin_roles()[0].name.clone();

    assert!(matches!(

        delete_role_row(&st, &builtin_name),

        Err(pks_common::error::PksError::PermissionDenied(_))

    ));



    write_role_row(&st, &custom_role("temp")).unwrap();

    delete_role_row(&st, "temp").unwrap();

    assert_eq!(st.row_count(SYS_ROLES), 0);

    delete_role_row(&st, "temp").unwrap(); // 幂等

}



/// is_table_missing 判定矩阵（严匹配口径，与 mapping_engine 宽匹配刻意不同）：

/// 本副本要求 `"table " ∧ " not found"` 双条件，避免 "key not found" 等

/// 非缺表错误误判（mapping_engine 的单 `contains("not found")` 会判 true）。

#[test]

fn is_table_missing_strict_matrix() {

    // 变体直判

    assert!(is_table_missing(&PksError::TableNotFound("t".into())));

    // StorageError 拍平口径

    assert!(is_table_missing(&PksError::StorageError(

        "namespace not found: x".into()

    )));

    assert!(is_table_missing(&PksError::StorageError("表 t 不存在".into())));

    assert!(is_table_missing(&PksError::StorageError(

        "table t not found".into()

    )));

    // 严匹配反例：单有 " not found" 无 "table " 前缀 → 不判缺表

    assert!(!is_table_missing(&PksError::StorageError(

        "key not found".into()

    )));

    // 非缺表错误

    assert!(!is_table_missing(&PksError::StorageError("disk full".into())));

    assert!(!is_table_missing(&PksError::ValidationError("v".into())));

}

