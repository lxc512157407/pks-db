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

         system_values: std::collections::HashMap::new()};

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

#[test]
fn killer_scan_defaults_and_apikey_index() {
    let st = MemStorage::new();
    let graph = dashmap::DashMap::new();
    ensure_user_tables(&st, &graph).unwrap();

    // 用户行只给必填两列：enabled/tenant_id/created_at/roles 全缺 → 默认值语义
    st.insert(SYS_USERS, 1, HashMap::from([
        ("user_id".into(), serde_json::json!("min")),
        ("kind".into(), serde_json::json!("human")),
    ])).unwrap();
    // roles 畸形 JSON → 解析失败回空（非脏行）
    st.insert(SYS_USERS, 2, HashMap::from([
        ("user_id".into(), serde_json::json!("badroles")),
        ("kind".into(), serde_json::json!("human")),
        ("roles".into(), serde_json::json!("not-a-json-array")),
    ])).unwrap();

    // 凭证行：api_key 类 → 反查索引；expires_at/created_at 缺省 0
    st.insert(SYS_CREDENTIALS, 11, HashMap::from([
        ("cred_id".into(), serde_json::json!("c1")),
        ("user_id".into(), serde_json::json!("min")),
        ("kind".into(), serde_json::json!("api_key")),
        ("key_hash".into(), serde_json::json!("hash-abc")),
    ])).unwrap();
    // 凭证脏行：缺 key_hash → 跳过
    st.insert(SYS_CREDENTIALS, 12, HashMap::from([
        ("cred_id".into(), serde_json::json!("c2")),
        ("user_id".into(), serde_json::json!("min")),
        ("kind".into(), serde_json::json!("api_key")),
    ])).unwrap();

    let data = scan_registry_data(&st).unwrap();
    let min = data.users.get("min").unwrap();
    assert!(min.enabled, "enabled 缺列默认 true");
    assert_eq!(min.created_at, 0, "created_at 缺列默认 0");
    assert!(min.tenant_id.is_empty(), "tenant_id 缺列默认空");
    let bad = data.users.get("badroles").unwrap();
    assert!(bad.roles.is_empty(), "roles 畸形 JSON 解析失败回空");

    assert_eq!(data.credentials.len(), 1, "凭证脏行跳过");
    let c = data.credentials.get("c1").unwrap();
    assert_eq!(c.expires_at, 0);
    assert_eq!(c.created_at, 0);
    assert_eq!(data.api_key_index.get("hash-abc"), Some(&"min".to_string()),
        "api_key 反查索引必建");
}

#[test]
fn killer_scan_compact_value_variant_arms() {
    use pks_common::value::{CompactValue, Row};
    use std::sync::Arc as Arc2;
    let st = MemStorage::new();
    let graph = dashmap::DashMap::new();
    ensure_user_tables(&st, &graph).unwrap();

    // 直接以 CompactValue 形态塞行（绕过 json 转换，直击 cv_* match 臂）：
    // SmallStr/String 双形态 / I64/U64/F64 三数值形态 / Bool/I64(1) 双布尔形态
    let row = Row {
        key: 1,
        field_names: Arc2::new(vec![
            "user_id".into(), "kind".into(), "roles".into(),
            "enabled".into(), "tenant_id".into(), "created_at".into(),
        ]),
        values: smallvec::smallvec![
            CompactValue::SmallStr(pks_common::value::SmallStr::new("u1").unwrap()), // cv_str SmallStr 臂
            CompactValue::String("human".into()),                                     // cv_str String 臂
            CompactValue::String("[\"reader\"]".into()),
            CompactValue::Bool(true),                                                 // cv_bool Bool 臂
            CompactValue::SmallStr(pks_common::value::SmallStr::new("t1").unwrap()),
            CompactValue::I64(77),                                                    // cv_i64 I64 臂
        ],
     system_values: std::collections::HashMap::new()};
    st.tables.write().unwrap().entry(SYS_USERS.into()).or_default().insert(1, row);

    let data = scan_registry_data(&st).unwrap();
    let u = data.users.get("u1").expect("SmallStr/String 臂解析");
    assert_eq!(u.kind, "human");
    assert_eq!(u.roles, vec!["reader".to_string()]);
    assert!(u.enabled, "Bool(true) 臂");
    assert_eq!(u.tenant_id, "t1");
    assert_eq!(u.created_at, 77, "I64 臂");

    // U64/F64 数值臂 + I64(1) 布尔臂
    let row2 = Row {
        key: 2,
        field_names: Arc2::new(vec![
            "user_id".into(), "kind".into(), "enabled".into(), "created_at".into(),
        ]),
        values: smallvec::smallvec![
            CompactValue::SmallStr(pks_common::value::SmallStr::new("u2").unwrap()),
            CompactValue::String("human".into()),
            CompactValue::I64(1),            // cv_bool I64!=0 臂
            CompactValue::F64(88.0),         // cv_i64 F64 臂
        ],
     system_values: std::collections::HashMap::new()};
    st.tables.write().unwrap().get_mut(SYS_USERS).unwrap().insert(2, row2);
    let data2 = scan_registry_data(&st).unwrap();
    let u2 = data2.users.get("u2").expect("u2");
    assert!(u2.enabled, "I64(1) → true");
    assert_eq!(u2.created_at, 88, "F64 → i64 截断");
}


#[test]
fn killer_load_custom_roles_three_faces() {
    let reg = RoleRegistry::default();
    let st = MemStorage::new();
    let graph = dashmap::DashMap::new();
    ensure_user_tables(&st, &graph).unwrap();

    // ① 缺 SYS_ROLES 表 → Ok(0)
    st.tables.write().unwrap().remove(SYS_ROLES);
    assert_eq!(load_custom_roles_into(&reg, &st).unwrap(), 0, "缺表 Ok(0)");

    // ② builtin 行跳过；③ 自定义行回灌 n=1 且 register 生效
    let custom = r#"{"name":"night_shift","permissions":[],"is_builtin":false}"#;
    let builtin = r#"{"name":"admin_builtin","permissions":[],"is_builtin":true}"#;
    st.insert(SYS_ROLES, 1, HashMap::from([
        ("role_json".into(), serde_json::json!(custom)),
        ("is_builtin".into(), serde_json::json!(false)),
    ])).unwrap();
    st.insert(SYS_ROLES, 2, HashMap::from([
        ("role_json".into(), serde_json::json!(builtin)),
        ("is_builtin".into(), serde_json::json!(true)),
    ])).unwrap();
    // 脏行：缺 role_json
    st.insert(SYS_ROLES, 3, HashMap::from([
        ("is_builtin".into(), serde_json::json!(false)),
    ])).unwrap();
    let n = load_custom_roles_into(&reg, &st).unwrap();
    assert_eq!(n, 1, "仅自定义 1 行回灌（builtin 跳/脏行跳）");
    assert!(reg.get("night_shift").is_some(), "回灌可查");
    assert!(reg.get("admin_builtin").is_none(), "builtin 不回灌");
}

#[test]
fn killer_delete_user_rows_cascade() {
    let st = MemStorage::new();
    let graph = dashmap::DashMap::new();
    ensure_user_tables(&st, &graph).unwrap();
    write_user_row(&st, &entry("victim")).unwrap();
    // 一条归属凭证 + 一条他人凭证
    st.insert(SYS_CREDENTIALS, 11, HashMap::from([
        ("cred_id".into(), serde_json::json!("c1")),
        ("user_id".into(), serde_json::json!("victim")),
        ("kind".into(), serde_json::json!("password")),
        ("key_hash".into(), serde_json::json!("h1")),
    ])).unwrap();
    st.insert(SYS_CREDENTIALS, 12, HashMap::from([
        ("cred_id".into(), serde_json::json!("c2")),
        ("user_id".into(), serde_json::json!("other")),
        ("kind".into(), serde_json::json!("password")),
        ("key_hash".into(), serde_json::json!("h2")),
    ])).unwrap();
    let n = delete_user_rows(&st, "victim").unwrap();
    assert_eq!(n, 1, "级联删 1 条归属凭证");
    assert_eq!(st.row_count(SYS_USERS), 0, "用户行删");
    assert_eq!(st.row_count(SYS_CREDENTIALS), 1, "他人凭证保留");
    // 幽灵用户：无行也 Ok(0)
    assert_eq!(delete_user_rows(&st, "ghost").unwrap(), 0);
}
