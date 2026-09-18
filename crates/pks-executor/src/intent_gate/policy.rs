//! 意图策略仓（DSQP v1.6 §10.3.16，plan37 S1）。
//!
//! 策略存系统表 `__pks_intent_policy`（table_name PK / policy JSON /
//! updated_at / updated_by），ensure_* 惯例 storage-direct 建（绕开
//! create_table 防审计/闸门递归）。内存缓存 + 系统表回源：
//! 读路径（每请求 L1 查询）不扫盘，写路径（admin 动作）双写。

use std::sync::Arc;
use std::time::Instant;

use dashmap::DashMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::entity::entity_def::EntityDef;
use crate::entity::field::{FieldDef, FieldType};
use crate::entity::graph::RelationGraph;
use crate::entity::registry::register_entity;
use crate::error::PksResult;
use crate::storage::pks_backend::{CompactValue, StorageBackend};

/// 意图策略系统表名（双下划线前缀 = 系统内部表）。
pub const SYS_INTENT_POLICY: &str = "__pks_intent_policy";

/// 表字段名常量。
pub mod fields {
    pub const TABLE_NAME: &str = "table_name";
    pub const POLICY: &str = "policy";
    pub const UPDATED_AT: &str = "updated_at";
    pub const UPDATED_BY: &str = "updated_by";
}

/// 治理档位（spec §10.3.16）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GovernanceMode {
    /// 不匹配放行 + warnings 回传 + 强制审计 `intent_match_result: "observed"`。
    #[default]
    Observe,
    /// 不命中即拦截（`INTENT_MISMATCH`）。
    Enforce,
}

/// L3 审批档位（v1.6 收尾：spec 审批双档的档位选择面）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalMode {
    /// 只做凭据格式校验 + 审计留痕（默认）。
    #[default]
    RecordOnly,
    /// 工单仓五维校验（token 相等/一次性消费/授权意图/行数上限/跨主体）。
    Verify,
}

/// 表级意图策略（policy 列的 JSON 结构）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IntentPolicy {
    /// 允许的意图标签集（L1 匹配面）。空集 + enforce = 全拦。
    #[serde(default)]
    pub intent_labels: Vec<String>,
    /// 临时标签的到期时间（Unix 秒；标签晋升防蠕变——超期视为已撤销）。
    #[serde(default)]
    pub label_expires: std::collections::HashMap<String, u64>,
    /// 治理档位（默认 observe）。
    #[serde(default)]
    pub governance_mode: GovernanceMode,
    /// 是否要求 L3 审批凭据（verify 档走 ApprovalVerifier）。
    #[serde(default)]
    pub approval_required: bool,
    /// 审批档位（v1.6 收尾：`"record_only"`（默认，格式校验+留痕）/
    /// `"verify"`（StaticTicketVerifier 工单仓五维校验））。仅当
    /// `approval_required = true` 时生效。
    #[serde(default)]
    pub approval_mode: ApprovalMode,
    /// 超过该行数的影响必须走 L2 确认（0 = 恒走确认，按毁灭性判定）。
    #[serde(default)]
    pub row_threshold: u64,
    /// 每表标签上限（防蠕变；默认 20，超限 fail-closed）。
    #[serde(default = "default_label_cap")]
    pub label_cap: usize,
}

impl Default for IntentPolicy {
    fn default() -> Self {
        // 手写：serde(default = …) 只在反序列化生效，derive Default 会给 0
        Self {
            intent_labels: Vec::new(),
            label_expires: std::collections::HashMap::new(),
            governance_mode: GovernanceMode::Observe,
            approval_required: false,
            approval_mode: ApprovalMode::RecordOnly,
            row_threshold: 0,
            label_cap: default_label_cap(),
        }
    }
}

fn default_label_cap() -> usize {
    20
}

/// 临时标签默认 TTL（秒）：7 天（spec 标签晋升防蠕变）。
pub const DEFAULT_LABEL_TTL_SECS: u64 = 7 * 24 * 3600;

impl IntentPolicy {
    /// 当前时刻生效的标签集（过滤已过期临时标签）。
    pub fn effective_labels(&self, now_unix: u64) -> Vec<String> {
        self.intent_labels
            .iter()
            .filter(|l| {
                self.label_expires
                    .get(*l)
                    .map(|&exp| now_unix < exp)
                    .unwrap_or(true) // 永久标签无到期记录
            })
            .cloned()
            .collect()
    }

    /// L1 匹配：`meta.why` 是否命中生效标签集。
    pub fn matches(&self, why: Option<&str>, now_unix: u64) -> bool {
        match why {
            Some(w) => self.effective_labels(now_unix).iter().any(|l| l == w),
            None => false,
        }
    }
}

/// `__pks_intent_policy` 表定义（ensure_* 惯例，同 audit_table）。
pub fn intent_policy_entity_def() -> EntityDef {
    EntityDef {
        table_name: SYS_INTENT_POLICY.into(),
        fields: vec![
            FieldDef {
                name: fields::TABLE_NAME.into(),
                field_type: FieldType::String,
                primary_key: true,
                indexed: true,
                ..Default::default()
            },
            FieldDef {
                name: fields::POLICY.into(),
                field_type: FieldType::Json,
                ..Default::default()
            },
            FieldDef {
                name: fields::UPDATED_AT.into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: fields::UPDATED_BY.into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 判断「表不存在」（与 audit_table::is_table_missing 同款语义，避免跨模块私有依赖；
/// 额外兼容 PaxBackend 的 `table X not found` 文案——内存后端 scan 走此路径）。
fn is_table_missing(e: &crate::error::PksError) -> bool {
    match e {
        crate::error::PksError::TableNotFound(_) => true,
        crate::error::PksError::StorageError(msg) => {
            msg.contains("namespace not found") || msg.contains("table") && msg.contains("not found")
        }
        _ => false,
    }
}

/// 确保策略表存在（幂等；storage namespace + entity_graph 双注册）。
pub fn ensure_intent_policy_table(
    storage: &Arc<dyn StorageBackend>,
    entity_graph: &DashMap<String, EntityDef>,
    relation_graph: &Arc<RelationGraph>,
) -> PksResult<()> {
    let registered = entity_graph.contains_key(SYS_INTENT_POLICY);
    let ns_exists = storage.scan(SYS_INTENT_POLICY).is_ok();
    if registered && ns_exists {
        return Ok(());
    }
    let entity = intent_policy_entity_def();
    if !ns_exists {
        storage.create_table(&entity)?;
    }
    if !registered {
        register_entity(entity_graph, relation_graph, entity);
    }
    Ok(())
}

/// 策略仓：内存缓存 + 系统表回源。
///
/// 缓存行有 5s 新鲜度（admin 改策略后至多 5s 生效——单机进程内；
/// 表写路径 [`IntentPolicyStore::set`] 双写缓存保证本节点即刻生效）。
pub struct IntentPolicyStore {
    storage: Arc<dyn StorageBackend>,
    cache: DashMap<String, (Option<IntentPolicy>, Instant)>,
}

impl IntentPolicyStore {
    pub fn new(storage: Arc<dyn StorageBackend>) -> Self {
        Self {
            storage,
            cache: DashMap::new(),
        }
    }

    /// 查表策略。`None` = 无策略（D8：默认 observe 档语义，由 gate 处理）。
    /// 系统表不存在（未 ensure）视为无策略——闸门静默放行非毁灭操作。
    pub fn get(&self, table: &str) -> PksResult<Option<IntentPolicy>> {
        if let Some(entry) = self.cache.get(table) {
            let (cached, at) = entry.value();
            if at.elapsed().as_secs() < 5 {
                return Ok(cached.clone());
            }
        }
        let loaded = self.load_from_table(table)?;
        self.cache.insert(
            table.to_string(),
            (loaded.clone(), Instant::now()),
        );
        Ok(loaded)
    }

    /// 使某表策略缓存失效（admin set/revoke 后跨实例一致性用）。
    ///
    /// 背景：IntentPolicyStore 是按 backend Arc 可多实例存在的轻对象
    /// （executor 闸门一个、admin dispatch 又临时 new 一个）——各实例
    /// cache 独立，写侧双写缓存只惠及自身。缺此失效时，executor 实例在
    /// miss 期缓存的 None 会压制刚写入的策略最多 5 秒 TTL。
    pub fn invalidate_cache(&self, table: &str) {
        self.cache.remove(table);
    }

    /// 写表策略（admin 动作路径；写盘 + 双写缓存）。
    ///
    /// 写前确保系统表存在：`replace_binary` 走 bitcask ensure_namespace 只建
    /// 热区 namespace，pax `tables` map 与 entity_graph 不会注册——后续任何
    /// 新 store 实例（executor 闸门 / IntentDefenseHook）按表回源 `scan`
    /// 直接 table not found，策略写入即丢（2026-08-27 上帝视角审计实锤）。
    /// `create_table` 是全注册路径（pax 表 + bitcask namespace + entity_graph
    /// + schemas 落盘），幂等可重入。
    pub fn set(
        &self,
        table: &str,
        policy: &IntentPolicy,
        updated_by: &str,
    ) -> PksResult<()> {
        // 缺表 → 建表；已存在 → create_table 幂等跳过。
        // 🟠-IP1 修复（2026-09-15 覆盖率补测实锤）：原条件
        // `scan(SYS_INTENT_POLICY).is_err()` 在 BitcaskBackend 上恒假——
        // 缺表时 scan 返回 Ok(空)（宽容语义），系统表永不创建；后续
        // replace_binary 经 ensure_namespace 把行写进无 entity 注册的
        // 孤儿 namespace，scan 反序列化丢行——set 后跨 store 实例 get
        // 恒 None，admin set_intent_policy 配置静默失效。改以 storage 的
        // 表清单为准（create_table 幂等：已注册时无副作用）。
        let entity = intent_policy_entity_def();
        let table_registered = self
            .storage
            .list_tables()?
            .iter()
            .any(|t| t == SYS_INTENT_POLICY);
        if !table_registered {
            self.storage.create_table(&entity)?;
        }
        let policy_json = serde_json::to_value(policy)
            .map_err(|e| crate::error::PksError::ValidationError(format!(
                "intent policy serialize failed: {e}"
            )))?;
        let values = vec![
            CompactValue::from_json_value(Value::String(table.to_string())),
            CompactValue::from_json_value(policy_json),
            CompactValue::from_json_value(Value::String(rfc3339_now())),
            CompactValue::from_json_value(Value::String(updated_by.to_string())),
        ];
        // upsert 语义：replace_binary = PUT（主键相同覆盖，量级 = 每表一行）
        let key = table_name_key(table);
        self.storage.replace_binary(SYS_INTENT_POLICY, key, &values)?;
        self.cache
            .insert(table.to_string(), (Some(policy.clone()), Instant::now()));
        Ok(())
    }

    fn load_from_table(&self, table: &str) -> PksResult<Option<IntentPolicy>> {
        let rows = match self.storage.scan(SYS_INTENT_POLICY) {
            Ok(r) => r,
            Err(e) if is_table_missing(&e) => return Ok(None),
            Err(e) => return Err(e),
        };

        for row in rows {
            let hit = row
                .values
                .iter()
                .zip(row.field_names.iter())
                .find(|(_, n)| n.as_str() == fields::TABLE_NAME)
                .and_then(|(v, _)| v.to_json_value().as_str().map(str::to_string))
                .is_some_and(|t| t == table);
            if hit {
                let policy_json = row
                    .values
                    .iter()
                    .zip(row.field_names.iter())
                    .find(|(_, n)| n.as_str() == fields::POLICY)
                    .map(|(v, _)| v.to_json_value())
                    .unwrap_or(Value::Null);
                // V3 编码往返兼容：Json 列经 bitcask 热区往返后退化为 String
                // （fast_scan decode_v3_string 统一返回 SmallStr/String）——
                // 字符串形态的 JSON 文本在此重新解析为对象。
                let policy_json = match policy_json {
                    Value::String(s) => serde_json::from_str::<Value>(&s).unwrap_or(Value::Null),
                    other => other,
                };
                return match serde_json::from_value::<IntentPolicy>(policy_json) {
                    Ok(p) => Ok(Some(p)),
                    Err(e) => Err(crate::error::PksError::ValidationError(format!(
                        "corrupted intent policy for table '{table}': {e}"
                    ))),
                };
            }
        }
        Ok(None)
    }
}

fn table_name_key(table: &str) -> i64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in table.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    (h as i64).abs()
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn rfc3339_now() -> String {
    // 秒级精度够用（策略表 updated_at 仅供人读；不做时区格式化）
    format!("{}", unix_now())
}


// ────────────────── 覆盖测试 ──────────────────

#[cfg(test)]
mod policy_tests {
    use super::*;

    /// IntentPolicy 默认值锚点（label_cap 20 手写 Default——serde default 只在反序列化生效）
    #[test]
    fn intent_policy_defaults() {
        let p = IntentPolicy::default();
        assert!(p.intent_labels.is_empty());
        assert!(p.label_expires.is_empty());
        assert_eq!(p.governance_mode, GovernanceMode::Observe);
        assert!(!p.approval_required);
        assert_eq!(p.approval_mode, ApprovalMode::RecordOnly);
        assert_eq!(p.row_threshold, 0);
        assert_eq!(p.label_cap, 20);
    }

    /// serde 命名契约：governance 小写 / approval snake_case
    #[test]
    fn serde_naming_contract() {
        assert_eq!(
            serde_json::to_value(GovernanceMode::Enforce).unwrap(),
            serde_json::json!("enforce")
        );
        assert_eq!(
            serde_json::to_value(ApprovalMode::RecordOnly).unwrap(),
            serde_json::json!("record_only")
        );
        assert_eq!(
            serde_json::to_value(ApprovalMode::Verify).unwrap(),
            serde_json::json!("verify")
        );
    }

    /// effective_labels：永久标签保留 / 有效临时保留 / 过期滤除
    #[test]
    fn effective_labels_expiry_filtering() {
        let policy = IntentPolicy {
            intent_labels: vec!["forever".into(), "temp_valid".into(), "temp_gone".into()],
            label_expires: [
                ("temp_valid".to_string(), 2000u64),
                ("temp_gone".to_string(), 1000u64),
            ]
            .into_iter()
            .collect(),
            ..Default::default()
        };
        let got = policy.effective_labels(1500);
        assert!(got.contains(&"forever".to_string()), "无到期记录 = 永久");
        assert!(got.contains(&"temp_valid".to_string()), "未过期保留");
        assert!(!got.contains(&"temp_gone".to_string()), "过期滤除");
    }

    /// matches：None → false（无 why 不命中）/ 命中生效标签 / 未命中 / 过期标签不命中
    #[test]
    fn matches_semantics() {
        let policy = IntentPolicy {
            intent_labels: vec!["pii_read".into()],
            label_expires: [("pii_read".to_string(), 100u64)].into_iter().collect(),
            ..Default::default()
        };
        assert!(!policy.matches(None, 50), "无 why → false");
        assert!(policy.matches(Some("pii_read"), 50), "未过期命中");
        assert!(!policy.matches(Some("pii_read"), 200), "过期即不命中");
        assert!(!policy.matches(Some("other"), 50), "非标签集成员");
    }

    /// table_name_key（FNV-1a）：确定性 + 异表异键 + 非负
    #[test]
    fn table_key_deterministic() {
        let a1 = table_name_key("orders");
        let a2 = table_name_key("orders");
        assert_eq!(a1, a2);
        assert_ne!(a1, table_name_key("orderz"));
        assert!(a1 >= 0, "abs 保证非负");
    }

    /// entity_def：表名 + 四字段 + table_name 主键
    #[test]
    fn entity_def_shape() {
        let def = intent_policy_entity_def();
        assert_eq!(def.table_name, SYS_INTENT_POLICY);
        let names: Vec<&str> = def.fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["table_name", "policy", "updated_at", "updated_by"]
        );
        assert!(def.fields[0].primary_key, "table_name 为主键");
    }

    /// is_table_missing：TableNotFound / "table X not found" 文案 / 其他错误不误判
    #[test]
    fn is_table_missing_matrix() {
        assert!(is_table_missing(&crate::error::PksError::TableNotFound("x".into())));
        assert!(is_table_missing(&crate::error::PksError::StorageError(
            "table foo not found".into()
        )));
        assert!(is_table_missing(&crate::error::PksError::StorageError(
            "namespace not found".into()
        )));
        assert!(!is_table_missing(&crate::error::PksError::StorageError(
            "disk full".into()
        )));
        assert!(!is_table_missing(&crate::error::PksError::ValidationError("x".into())));
    }

    /// store set/get 往返（BitcaskBackend::open_memory；🟠-IP1 list_tables 建表路径）
    #[test]
    fn store_set_get_roundtrip() {
        use crate::storage::bitcask_backend::BitcaskBackend;
        use pks_common::storage_backend::StorageBackend;
        use std::sync::Arc;

        let storage: Arc<dyn StorageBackend> = Arc::new(BitcaskBackend::open_memory().unwrap());
        let store = IntentPolicyStore::new(Arc::clone(&storage));

        // 未 ensure 的空库：get → None（表缺失静默无策略）
        assert!(store.get("orders").unwrap().is_none());

        let policy = IntentPolicy {
            intent_labels: vec!["pii_read".into()],
            governance_mode: GovernanceMode::Enforce,
            ..Default::default()
        };
        store.set("orders", &policy, "tester").expect("set 应自建表");

        let back = store.get("orders").unwrap().expect("set 后立即可读（双写缓存）");
        assert_eq!(back.governance_mode, GovernanceMode::Enforce);
        assert_eq!(back.intent_labels, vec!["pii_read".to_string()]);

        // invalidate 后仍可从系统表回源（跨实例一致性契约）
        store.invalidate_cache("orders");
        let reloaded = store.get("orders").unwrap().expect("回源命中");
        assert_eq!(reloaded.governance_mode, GovernanceMode::Enforce);

        // 未设置表 → None
        assert!(store.get("ghost").unwrap().is_none());
    }

    /// label 超过 label_cap 由调用侧校验（policy 自身不设防——契约面在 create_table 门）
    #[test]
    fn default_ttl_constant() {
        assert_eq!(DEFAULT_LABEL_TTL_SECS, 7 * 24 * 3600);
    }
}
