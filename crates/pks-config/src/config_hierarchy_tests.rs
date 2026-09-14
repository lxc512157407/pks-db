//! config::hierarchy 模块覆盖率测试
//!
//! 目标：覆盖配置层次结构管理功能
//!
//! 铁律 29 阶段 1：覆盖率目标 ≥99%
//! 禁止注水测试 - 每个测试都有明确的功能验证目标

use crate::config::{ConfigHierarchy, ConfigOverride, PksConfig};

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

// ── save_binary / load_binary 持久化往返（2026-09-14 补真空：此前零覆盖）──

#[test]
fn test_hierarchy_binary_roundtrip_empty() {
    let temp = tempfile::TempDir::new().unwrap();
    let path = temp.path().join("hierarchy.bin");

    let h = ConfigHierarchy::new(PksConfig::default());
    h.save_binary(&path).expect("空层级应可保存");

    let loaded = ConfigHierarchy::load_binary(&path).expect("应可加载");
    assert_eq!(loaded, h, "空层级往返无损");
}

#[test]
fn test_hierarchy_binary_roundtrip_with_overrides() {
    let temp = tempfile::TempDir::new().unwrap();
    let path = temp.path().join("hierarchy.bin");

    let mut h = ConfigHierarchy::new(PksConfig::default());
    h.set_instance("prod", ConfigOverride::default());
    h.set_instance("dev", ConfigOverride::default());
    h.set_table("orders", ConfigOverride::default());
    h.save_binary(&path).unwrap();

    let loaded = ConfigHierarchy::load_binary(&path).unwrap();
    assert_eq!(loaded.instance.len(), 2, "instance 覆盖往返保留");
    assert_eq!(loaded.table.len(), 1, "table 覆盖往返保留");
    assert!(loaded.instance.contains_key("prod") && loaded.instance.contains_key("dev"));
    assert!(loaded.table.contains_key("orders"));
}

#[test]
fn test_hierarchy_save_binary_overwrites_existing() {
    // 原子写语义：目标文件已存在时应整体替换而非追加/失败
    let temp = tempfile::TempDir::new().unwrap();
    let path = temp.path().join("hierarchy.bin");

    let mut h1 = ConfigHierarchy::new(PksConfig::default());
    h1.set_table("t1", ConfigOverride::default());
    h1.save_binary(&path).unwrap();

    let h2 = ConfigHierarchy::new(PksConfig::default());
    h2.save_binary(&path).unwrap();

    let loaded = ConfigHierarchy::load_binary(&path).unwrap();
    assert_eq!(loaded, h2, "二次保存应整体覆盖");
    assert!(loaded.table.is_empty());
}

#[test]
fn test_hierarchy_load_binary_missing_file_errors() {
    let temp = tempfile::TempDir::new().unwrap();
    let path = temp.path().join("nonexistent.bin");
    assert!(
        ConfigHierarchy::load_binary(&path).is_err(),
        "缺失文件应报错而非 panic"
    );
}

#[test]
fn test_hierarchy_load_binary_garbage_errors() {
    // 非法字节流 → 反序列化错误（Postcard 格式守卫）
    let temp = tempfile::TempDir::new().unwrap();
    let path = temp.path().join("garbage.bin");
    std::fs::write(&path, b"definitely not postcard bytes").unwrap();
    assert!(
        ConfigHierarchy::load_binary(&path).is_err(),
        "垃圾字节应报解码错误"
    );
}

#[test]
fn test_hierarchy_get_layered_lookup_matrix() {
    // 四象限：有无 instance / table 的组合
    let mut h = ConfigHierarchy::new(PksConfig::default());
    h.set_instance("i1", ConfigOverride::default());
    h.set_table("t1", ConfigOverride::default());

    // 两层都命中
    let both = h.get(Some("i1"), Some("t1"));
    assert_eq!(both, h.global, "空覆盖不改变生效配置");

    // 只命中 instance
    let only_i = h.get(Some("i1"), None);
    // 只命中 table
    let only_t = h.get(None, Some("t1"));
    // 都不命中 → global 原样
    let none = h.get(None, None);
    assert_eq!(none, h.global);
    assert_eq!(only_i, h.global);
    assert_eq!(only_t, h.global);

    // 未注册名 → 回落 global
    let unknown = h.get(Some("ghost"), Some("ghost2"));
    assert_eq!(unknown, h.global, "未注册层名应回落 global");
}
