use super::*;
use crate::entity::FieldType as TemplateFieldType;
/// 映射模板：一套可复用的字段映射规则。
///
/// 用户可把一次推断结果（含手动调整）保存为模板，下次同类迁移直接 `load_template` 套用。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MappingTemplate {
    /// 模板名（唯一标识）。
    pub name: String,
    /// 源类型描述（如 "PostgreSQL"、"CSV"，纯展示用）。
    pub source_type: String,
    /// 目标表名（仅作模板元信息，套用时可覆盖）。
    pub target_table: String,
    /// 映射规则列表。
    pub mappings: Vec<FieldMapping>,
    /// 被套用次数（每次 `record_template_use` 累加）。
    #[serde(default)]
    pub use_count: i64,
    /// 最后套用时间（RFC3339 字符串，未使用过则为 None）。
    #[serde(default)]
    pub last_used: Option<String>,
}

impl MappingTemplate {
    /// 从推断结果构建模板（初始 use_count = 0）。
    pub fn from_result(
        name: impl Into<String>,
        source_type: impl Into<String>,
        target_table: impl Into<String>,
        result: &MappingResult,
    ) -> Self {
        Self {
            name: name.into(),
            source_type: source_type.into(),
            target_table: target_table.into(),
            mappings: result.mappings.clone(),
            use_count: 0,
            last_used: None,
        }
    }
}

/// `__mapping_templates` 系统表名。
pub const SYS_MAPPING_TEMPLATES: &str = "__mapping_templates";

/// 构造模板系统表的 EntityDef（name 为主键，5 个字段）。
pub(crate) fn mapping_templates_entity_def() -> crate::entity::EntityDef {
    use crate::entity::{EntityDef, FieldDef, FieldType};
    EntityDef {
        table_name: SYS_MAPPING_TEMPLATES.into(),
        fields: vec![
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "source_type".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "target_table".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "mappings_json".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "use_count".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "last_used".into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 由任意字符串生成稳定的 i64 存储 key。
///
/// 用于以"名称"为逻辑主键的系统表（`__mapping_templates` / `__foreign_tables`）。
///
/// 取代旧的"字节求和"策略——后者对 anagram（如 `"ab"` / `"ba"`）必碰撞，
/// 导致同名行互相覆盖。这里用 SipHash（`DefaultHasher` 固定种子）：
/// - **确定性**：同一进程内同一字符串恒等；
/// - **碰撞概率 ~2^-64**，工程上可忽略；读路径仍带名称校验 + scan 兜底，
///   故即便碰撞也不会取错行。
pub fn stable_str_key(name: &str) -> i64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut h = DefaultHasher::new();
    name.hash(&mut h);
    h.finish() as i64
}

/// 一次性把 `__mapping_templates` 中所有行的存储 key 迁移到 `stable_str_key`。
///
/// 旧数据用"字节求和"写入，key 与新算法不一致；这里对每行按其 `name` 字段
/// 重算新 key，若 `row.key != new_key` 则在新 key 下重插、删除旧 key。
/// 幂等：再次运行时所有行 key 已正确，不产生任何写操作。
pub(crate) fn migrate_template_keys(db: &crate::engine::PksDb) -> PksResult<()> {
    let storage = db.storage();
    let rows = storage.scan(SYS_MAPPING_TEMPLATES)?;
    for row in &rows {
        let name = row
            .field_names
            .iter()
            .zip(row.values.iter())
            .find(|(k, _)| k.as_str() == "name")
            .and_then(|(_, v)| v.as_str())
            .unwrap_or_default();
        let new_key = stable_str_key(name);
        if row.key == new_key {
            continue;
        }
        let values: HashMap<String, serde_json::Value> = row
            .field_names
            .iter()
            .zip(row.values.iter())
            .map(|(k, v)| (k.clone(), v.to_json_value()))
            .collect();
        storage.insert(SYS_MAPPING_TEMPLATES, new_key, values)?;
        storage.delete(SYS_MAPPING_TEMPLATES, row.key)?;
    }
    Ok(())
}

/// 判断错误是否表示"表/命名空间不存在"（三种形态都要识别）。
///
/// 存储层对不存在表的 scan 有多种错误形态：`TableNotFound`（语义化）、
/// `StorageError("namespace not found: X")`（bitcask 路径）、
/// `StorageError("table X not found")`（PaxBackend do_scan 等 helper）。
/// `ensure_*` 函数需要全部当作"表缺失 → 可创建"。
pub(crate) fn is_table_missing(e: &crate::error::PksError) -> bool {
    match e {
        crate::error::PksError::TableNotFound(_) => true,
        crate::error::PksError::StorageError(msg) => {
            msg.contains("namespace not found") || msg.contains("not found")
        }
        _ => false,
    }
}

/// 确保 `__mapping_templates` 表存在（幂等），并把旧"字节求和" key 迁移到稳定 key。
///
/// **探测方式**：用 `entity_graph`（schema 注册表）判断表是否已 `create_table`，
/// 而非 `storage.scan()`。原因：scan 对「namespace 不存在」与「namespace 存在但 0 行」
/// 都返回 `Ok(empty)`（count().unwrap_or(0)==0 快路径），无法区分，导致此函数误判
/// 表已存在而跳过建表，后续 load_template 的 `get()` 才报 "namespace not found"。
pub fn ensure_mapping_templates_table(db: &crate::engine::PksDb) -> PksResult<()> {
    if db.entity_graph().contains_key(SYS_MAPPING_TEMPLATES) {
        // 表已存在：兼容旧版本写入的"字节求和" key（迁移是幂等的）
        migrate_template_keys(db)
    } else {
        db.create_table(mapping_templates_entity_def())
    }
}

/// 保存/覆盖一个映射模板（按 `name` upsert 语义）。
///
/// 已存在的同名模板会被覆盖（use_count 与 last_used 保留旧值，避免被重置）。
pub fn save_template(db: &crate::engine::PksDb, template: &MappingTemplate) -> PksResult<()> {
    ensure_mapping_templates_table(db)?;
    let storage = db.storage();

    // 若已存在同名模板，保留其 use_count / last_used（覆盖只换映射规则）
    let prev = load_template(db, &template.name)?;
    let (use_count, last_used) = match &prev {
        Some(t) => (t.use_count, t.last_used.clone()),
        None => (0, None),
    };

    let mappings_json = serde_json::to_string(&template.mappings)
        .map_err(crate::error::PksError::Json)?;

    let values = std::collections::HashMap::from([
        (
            "name".into(),
            serde_json::Value::String(template.name.clone()),
        ),
        (
            "source_type".into(),
            serde_json::Value::String(template.source_type.clone()),
        ),
        (
            "target_table".into(),
            serde_json::Value::String(template.target_table.clone()),
        ),
        (
            "mappings_json".into(),
            serde_json::Value::String(mappings_json),
        ),
        (
            "use_count".into(),
            serde_json::Value::Number(use_count.into()),
        ),
        (
            "last_used".into(),
            last_used
                .map(serde_json::Value::String)
                .unwrap_or(serde_json::Value::Null),
        ),
    ]);

    // name 的稳定哈希作为 key（SipHash，碰撞概率 ~2^-64；旧"字节求和"策略对
    // anagram 必碰撞，已由 ensure_mapping_templates_table 一次性迁移）
    let key = stable_str_key(&template.name);

    storage.insert(SYS_MAPPING_TEMPLATES, key, values)
}

/// 加载指定名称的模板。
///
/// 读路径用 `scan` 全表 + Rust 端按 `name` 字段过滤。模板表行数很少（用户保存的
/// 映射模板，通常几十个量级），scan 的开销可忽略，且避免了 `get()` 在部分 backend
/// 上对刚创建的 namespace 报 "namespace not found" 的兼容性问题。
pub fn load_template(db: &crate::engine::PksDb, name: &str) -> PksResult<Option<MappingTemplate>> {
    ensure_mapping_templates_table(db)?;
    let storage = db.storage();
    let rows = storage.scan(SYS_MAPPING_TEMPLATES)?;
    for row in rows {
        let map: std::collections::HashMap<String, &crate::storage::pks_backend::CompactValue> =
            row.field_names
                .iter()
                .zip(row.values.iter())
                .map(|(k, v)| (k.clone(), v))
                .collect();
        if map.get("name").and_then(|v| v.as_str()) == Some(name) {
            return Ok(Some(row_to_template(&map)?));
        }
    }
    Ok(None)
}

/// 列出全部模板（按 use_count 降序）。
pub fn list_templates(db: &crate::engine::PksDb) -> PksResult<Vec<MappingTemplate>> {
    ensure_mapping_templates_table(db)?;
    let storage = db.storage();
    let rows = storage.scan(SYS_MAPPING_TEMPLATES)?;

    let mut templates = Vec::with_capacity(rows.len());
    for row in rows {
        let map: std::collections::HashMap<String, &crate::storage::pks_backend::CompactValue> =
            row.field_names
                .iter()
                .zip(row.values.iter())
                .map(|(k, v)| (k.clone(), v))
                .collect();
        if let Ok(t) = row_to_template(&map) {
            templates.push(t);
        }
    }
    templates.sort_by_key(|t| std::cmp::Reverse(t.use_count));
    Ok(templates)
}

/// 删除指定名称的模板。返回是否确实删除了。
///
/// 用 `scan` 定位行（按 `name` 字段匹配，防哈希碰撞误删），再用该行的存储 key 删除。
/// 模板表行数少，scan 开销可忽略，且避免了 `get()` 在部分 backend 上的 namespace 兼容性问题。
pub fn delete_template(db: &crate::engine::PksDb, name: &str) -> PksResult<bool> {
    ensure_mapping_templates_table(db)?;
    let storage = db.storage();
    for row in storage.scan(SYS_MAPPING_TEMPLATES)? {
        let row_name = row
            .field_names
            .iter()
            .zip(row.values.iter())
            .find(|(k, _)| k.as_str() == "name")
            .and_then(|(_, v)| v.as_str())
            .unwrap_or_default();
        if row_name == name {
            storage.delete(SYS_MAPPING_TEMPLATES, row.key)?;
            return Ok(true);
        }
    }
    Ok(false)
}

/// 记录一次模板套用：use_count += 1，last_used = now。
pub fn record_template_use(db: &crate::engine::PksDb, name: &str) -> PksResult<()> {
    let mut t = load_template(db, name)?
        .ok_or_else(|| crate::error::PksError::StorageError(format!("template '{name}' does not exist")))?;
    t.use_count += 1;
    t.last_used = Some(chrono::Utc::now().to_rfc3339());
    // save 会保留旧 use_count/last_used，所以这里先临时覆盖再存——
    // 但 save 内部又会读旧值，故采用"强制写入"路径：直接 insert。
    force_save_template(db, &t)
}

/// 强制写入模板（不保留旧 use_count/last_used，内部用）。
pub(crate) fn force_save_template(db: &crate::engine::PksDb, template: &MappingTemplate) -> PksResult<()> {
    ensure_mapping_templates_table(db)?;
    let storage = db.storage();
    let mappings_json = serde_json::to_string(&template.mappings)
        .map_err(crate::error::PksError::Json)?;

    let values = std::collections::HashMap::from([
        (
            "name".into(),
            serde_json::Value::String(template.name.clone()),
        ),
        (
            "source_type".into(),
            serde_json::Value::String(template.source_type.clone()),
        ),
        (
            "target_table".into(),
            serde_json::Value::String(template.target_table.clone()),
        ),
        (
            "mappings_json".into(),
            serde_json::Value::String(mappings_json),
        ),
        (
            "use_count".into(),
            serde_json::Value::Number(template.use_count.into()),
        ),
        (
            "last_used".into(),
            template
                .last_used
                .clone()
                .map(serde_json::Value::String)
                .unwrap_or(serde_json::Value::Null),
        ),
    ]);

    // 01 🟠-1 修复：force_save_template 必须与 save/load/delete 使用同一 key 算法（SipHash），
    // 否则 anagram 名（"ab"/"ba"）字节和相同导致覆盖。
    let key = stable_str_key(&template.name);
    storage.insert(SYS_MAPPING_TEMPLATES, key, values)
}

/// 把存储行解析为 MappingTemplate。
pub(crate) fn row_to_template(
    map: &std::collections::HashMap<String, &crate::storage::pks_backend::CompactValue>,
) -> PksResult<MappingTemplate> {
    let name = map
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let source_type = map
        .get("source_type")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let target_table = map
        .get("target_table")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let mappings_json = map
        .get("mappings_json")
        .and_then(|v| v.as_str())
        .unwrap_or("[]");
    let mappings: Vec<FieldMapping> = serde_json::from_str(mappings_json)
        .map_err(crate::error::PksError::Json)?;
    let use_count = map.get("use_count").and_then(|v| v.as_i64()).unwrap_or(0);
    let last_used = map
        .get("last_used")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    // 抑制未使用导入告警（FieldType 在模板 schema 构造时已用）
    let _ = TemplateFieldType::I64;

    Ok(MappingTemplate {
        name,
        source_type,
        target_table,
        mappings,
        use_count,
        last_used,
    })
}

