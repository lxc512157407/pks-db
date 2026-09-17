/// 关联定义与访问级别、命名空间模式
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelationDef {
    pub target_table: String,
    pub key: String,
    pub target_key: String,
    pub access: AccessLevel,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum AccessLevel {
    Auto,
    Explicit,
    Private,
}

/// 控制表数据的内部管理方式。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "lowercase")]
pub enum NamespaceMode {
    /// Region 分区 + 封存时优化（Zone Map, Field Index, Dead Map）。
    /// 适用于 AI Agent 查询模式（点过滤、多条件）。
    #[default]
    Region,
    /// 普通 emdb Bitcask + SkipMap。适用于范围扫描密集的表（事件日志、时序）。
    Legacy,
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── AccessLevel serde 契约 ──────────────────────────────────

    #[test]
    fn access_level_serde_lowercase_roundtrip() {
        for (name, level) in [
            ("auto", AccessLevel::Auto),
            ("explicit", AccessLevel::Explicit),
            ("private", AccessLevel::Private),
        ] {
            let json = serde_json::to_string(&level).unwrap();
            assert_eq!(json, format!("\"{name}\""));
            let back: AccessLevel = serde_json::from_str(&json).unwrap();
            assert_eq!(back, level);
        }
    }

    #[test]
    fn access_level_invalid_name_rejected() {
        assert!(serde_json::from_str::<AccessLevel>("\"public\"").is_err());
    }

    // ── NamespaceMode serde 契约 ────────────────────────────────

    #[test]
    fn namespace_mode_default_is_region() {
        assert_eq!(NamespaceMode::default(), NamespaceMode::Region);
    }

    #[test]
    fn namespace_mode_serde_roundtrip() {
        let region: NamespaceMode = serde_json::from_str("\"region\"").unwrap();
        assert_eq!(region, NamespaceMode::Region);
        let legacy: NamespaceMode = serde_json::from_str("\"legacy\"").unwrap();
        assert_eq!(legacy, NamespaceMode::Legacy);
        assert!(serde_json::from_str::<NamespaceMode>("\"cluster\"").is_err());
    }

    #[test]
    fn namespace_mode_missing_field_defaults_to_region() {
        // RelationDef 无 mode 字段；这里验证 serde(default) 语义本身
        #[derive(Deserialize)]
        struct Wrapper {
            #[serde(default)]
            mode: NamespaceMode,
        }
        let w: Wrapper = serde_json::from_str("{}").unwrap();
        assert_eq!(w.mode, NamespaceMode::Region);
    }

    // ── RelationDef serde 契约 ──────────────────────────────────

    #[test]
    fn relation_def_serde_roundtrip() {
        let rel = RelationDef {
            target_table: "orders".into(),
            key: "customer_id".into(),
            target_key: "id".into(),
            access: AccessLevel::Explicit,
        };
        let bytes = serde_json::to_vec(&rel).unwrap();
        let back: RelationDef = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(back.target_table, "orders");
        assert_eq!(back.key, "customer_id");
        assert_eq!(back.target_key, "id");
        assert_eq!(back.access, AccessLevel::Explicit);
    }

    #[test]
    fn relation_def_json_field_names() {
        let rel = RelationDef {
            target_table: "t2".into(),
            key: "k".into(),
            target_key: "tk".into(),
            access: AccessLevel::Private,
        };
        let v: serde_json::Value = serde_json::to_value(&rel).unwrap();
        assert_eq!(v["target_table"], "t2");
        assert_eq!(v["key"], "k");
        assert_eq!(v["target_key"], "tk");
        assert_eq!(v["access"], "private");
    }
}
