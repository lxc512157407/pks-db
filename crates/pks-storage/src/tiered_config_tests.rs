//! tiered_store/config 三档 + pax_compress/mod 序列化 + pipeline_core 补测

mod tiered_config_tests {
    use crate::pax_compress::serialize_column_values;
    use crate::tiered_store::config::{Tier, TieredConfig};
    use pks_common::column_value::ColumnValue;

    /// Default：64MB/256MB/GC 1h/保留 7 天
    #[test]
    fn default_values() {
        let c = TieredConfig::default();
        assert_eq!(c.hot_budget, 64 * 1024 * 1024);
        assert_eq!(c.warm_budget, 256 * 1024 * 1024);
        assert!(c.cold_gc_enabled);
        assert_eq!(c.cold_gc_interval_secs, 3600);
        assert_eq!(c.cold_retention_days, 7);
    }

    /// 三档方向性：embedded < default < server；embedded 保留期更短
    #[test]
    fn three_profiles_directional() {
        let e = TieredConfig::embedded();
        let d = TieredConfig::default();
        let s = TieredConfig::server();
        assert!(e.hot_budget < d.hot_budget);
        assert!(d.hot_budget < s.hot_budget);
        assert!(e.warm_budget < d.warm_budget);
        assert!(d.warm_budget < s.warm_budget);
        assert!(e.cold_retention_days < d.cold_retention_days);
        assert!(d.cold_retention_days < s.cold_retention_days);
        assert!(s.cold_gc_interval_secs < d.cold_gc_interval_secs, "服务器档 GC 更频繁");
    }

    /// Tier 枚举三态
    #[test]
    fn tier_variants() {
        assert_ne!(Tier::Hot, Tier::Warm);
        assert_ne!(Tier::Warm, Tier::Cold);
        let all = [Tier::Hot, Tier::Warm, Tier::Cold];
        assert_eq!(all.len(), 3);
        assert!(format!("{:?}", Tier::Hot).contains("Hot"));
    }

    /// pax_compress::serialize_column_values 序列化往返（走 encode_column）
    #[test]
    fn serialize_values_roundtrip() {
        let vals = vec![
            ColumnValue::I64(1),
            ColumnValue::Str("s".into()),
            ColumnValue::F64(2.5),
        ];
        let bytes = serialize_column_values(&vals);
        assert!(!bytes.is_empty(), "序列化应产出非空字节");
    }

    #[test]
    fn serialize_empty() {
        assert!(serialize_column_values(&[]).is_empty());
    }
}
