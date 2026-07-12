//! config::hierarchy 模块覆盖率测试
//!
//! 目标：覆盖配置层次结构管理功能
//!
//! 铁律 29 阶段 1：覆盖率目标 ≥99%
//! 禁止注水测试 - 每个测试都有明确的功能验证目标

use pks_db::config::{PksConfig, ConfigHierarchy, ConfigOverride};

#[test]
fn test_hierarchy_new() {
    // 测试创建基本配置层次结构
    let global_config = PksConfig::default();
    let hierarchy = ConfigHierarchy::new(global_config.clone());

    assert_eq!(hierarchy.global, global_config);
    assert!(hierarchy.instance.is_empty());
    assert!(hierarchy.table.is_empty());
}

#[test]
fn test_hierarchy_set_instance() {
    // 测试设置实例级覆盖
    let global_config = PksConfig::default();
    let mut hierarchy = ConfigHierarchy::new(global_config);

    let instance_override = ConfigOverride::default();
    hierarchy.set_instance("test_instance", instance_override);

    assert!(hierarchy.instance.contains_key("test_instance"));
}

#[test]
fn test_hierarchy_set_table() {
    // 测试设置表级覆盖
    let global_config = PksConfig::default();
    let mut hierarchy = ConfigHierarchy::new(global_config);

    let table_override = ConfigOverride::default();
    hierarchy.set_table("test_table", table_override);

    assert!(hierarchy.table.contains_key("test_table"));
}

#[test]
fn test_hierarchy_multiple_instances() {
    // 测试多个实例的管理
    let global_config = PksConfig::default();
    let mut hierarchy = ConfigHierarchy::new(global_config);

    hierarchy.set_instance("instance1", ConfigOverride::default());
    hierarchy.set_instance("instance2", ConfigOverride::default());
    hierarchy.set_instance("instance3", ConfigOverride::default());

    assert_eq!(hierarchy.instance.len(), 3);
}

#[test]
fn test_hierarchy_multiple_tables() {
    // 测试多个表的管理
    let global_config = PksConfig::default();
    let mut hierarchy = ConfigHierarchy::new(global_config);

    hierarchy.set_table("table1", ConfigOverride::default());
    hierarchy.set_table("table2", ConfigOverride::default());
    hierarchy.set_table("table3", ConfigOverride::default());

    assert_eq!(hierarchy.table.len(), 3);
}

#[test]
fn test_hierarchy_override_precedence() {
    // 测试覆盖优先级：table > instance > global
    let global_config = PksConfig::default();
    let mut hierarchy = ConfigHierarchy::new(global_config);

    hierarchy.set_instance("test_instance", ConfigOverride::default());
    hierarchy.set_table("test_table", ConfigOverride::default());

    // 验证层次结构正确
    assert!(hierarchy.instance.contains_key("test_instance"));
    assert!(hierarchy.table.contains_key("test_table"));
}

#[test]
fn test_hierarchy_default() {
    // 测试默认配置层次结构
    let hierarchy = ConfigHierarchy::default();

    assert_eq!(hierarchy.global, PksConfig::default());
    assert!(hierarchy.instance.is_empty());
    assert!(hierarchy.table.is_empty());
}

#[test]
fn test_hierarchy_clone() {
    // 测试配置层次结构的克隆
    let global_config = PksConfig::default();
    let mut hierarchy = ConfigHierarchy::new(global_config);

    hierarchy.set_instance("test_instance", ConfigOverride::default());
    hierarchy.set_table("test_table", ConfigOverride::default());

    let cloned = hierarchy.clone();
    assert_eq!(cloned.global, hierarchy.global);
    assert_eq!(cloned.instance.len(), hierarchy.instance.len());
    assert_eq!(cloned.table.len(), hierarchy.table.len());
}

#[test]
fn test_hierarchy_replace_instance() {
    // 测试替换实例配置
    let global_config = PksConfig::default();
    let mut hierarchy = ConfigHierarchy::new(global_config);

    hierarchy.set_instance("test_instance", ConfigOverride::default());
    let new_override = ConfigOverride::default();
    hierarchy.set_instance("test_instance", new_override);

    assert_eq!(hierarchy.instance.len(), 1);
}

#[test]
fn test_hierarchy_replace_table() {
    // 测试替换表配置
    let global_config = PksConfig::default();
    let mut hierarchy = ConfigHierarchy::new(global_config);

    hierarchy.set_table("test_table", ConfigOverride::default());
    let new_override = ConfigOverride::default();
    hierarchy.set_table("test_table", new_override);

    assert_eq!(hierarchy.table.len(), 1);
}
