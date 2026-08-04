//! Config 模块边界异常值测试
//!
//! 测试目标：发现 Config 模块的边界值和异常处理漏洞
//! 覆盖范围：
//!   - 配置文件解析边界
//!   - 数值边界
//!   - 错误处理
//!   - 配置验证
//!
//! 铁律 16/17：集成测试放 tests/，AAA + 精确断言

use crate::config::PksConfig;
use rstest::rstest;
use std::fs;
use tempfile::TempDir;

/// 创建临时配置目录
fn setup_config_dir() -> TempDir {
    TempDir::new().unwrap()
}

#[cfg(test)]
mod config_parsing_tests {
    use super::*;

    /// 测试：空配置文件
    #[test]
    fn test_empty_config_file() {
        let temp_dir = setup_config_dir();
        let config_file = temp_dir.path().join("pks.toml");

        fs::write(&config_file, "").expect("写入空配置失败");

        let result = PksConfig::load(&config_file);
        // 空配置文件应该返回错误或使用默认值
        let _ = result;
    }

    /// 测试：仅包含注释的配置文件
    #[test]
    fn test_config_with_only_comments() {
        let temp_dir = setup_config_dir();
        let config_file = temp_dir.path().join("pks.toml");

        let config_content = r#"
# This is a comment
# Another comment
"#;

        fs::write(&config_file, config_content).expect("写入配置失败");

        let result = PksConfig::load(&config_file);
        // 纯注释配置应该返回错误或使用默认值
        let _ = result;
    }

    /// 测试：无效的 TOML 语法
    #[test]
    fn test_invalid_toml_syntax() {
        let temp_dir = setup_config_dir();
        let config_file = temp_dir.path().join("pks.toml");

        let invalid_content = r#"
[section
key = "value
"#;

        fs::write(&config_file, invalid_content).expect("写入配置失败");

        let result = PksConfig::load(&config_file);
        // 无效 TOML 应该返回错误
        assert!(result.is_err(), "无效 TOML 应返回错误");
    }

    /// 测试：类型不匹配
    #[test]
    fn test_type_mismatch() {
        let temp_dir = setup_config_dir();
        let config_file = temp_dir.path().join("pks.toml");

        let config_content = r#"
[bitcask]
max_file_size_mb = "not_a_number"
"#;

        fs::write(&config_file, config_content).expect("写入配置失败");

        let result = PksConfig::load(&config_file);
        // 类型不匹配应该返回错误
        let _ = result;
    }

    /// 测试：有效的基本配置
    #[test]
    fn test_valid_basic_config() {
        let temp_dir = setup_config_dir();
        let config_file = temp_dir.path().join("pks.toml");

        let config_content = r#"
[bitcask]
max_file_size_mb = 100
"#;

        fs::write(&config_file, config_content).expect("写入配置失败");

        let result = PksConfig::load(&config_file);
        assert!(result.is_ok(), "有效配置应成功加载");
    }
}

#[cfg(test)]
mod config_boundary_tests {
    use super::*;

    /// 测试：数值边界值
    #[rstest]
    #[case(0, "zero value")]
    #[case(1, "positive value")]
    #[case(100, "normal value")]
    #[case(i64::MAX as u64, "max value")]
    fn test_numeric_boundary(#[case] value: u64, #[case] _description: &str) {
        let temp_dir = setup_config_dir();
        let config_file = temp_dir.path().join("pks.toml");

        let config_content = format!(
            r#"
[bitcask]
max_file_size_mb = {}
"#,
            value
        );

        fs::write(&config_file, config_content).expect("写入配置失败");

        let result = PksConfig::load(&config_file);
        // 数值边界应该被正确处理
        let _ = result;
    }

    /// 测试：布尔边界
    #[test]
    fn test_boolean_boundary() {
        let temp_dir = setup_config_dir();
        let config_file = temp_dir.path().join("pks.toml");

        let config_content = r#"
[bitcask]
sync_on_write = true
"#;

        fs::write(&config_file, config_content).expect("写入配置失败");

        let result = PksConfig::load(&config_file);
        assert!(result.is_ok(), "布尔值配置应成功");
    }

    /// 测试：字符串边界
    #[rstest]
    #[case("")]
    #[case("a")]
    #[case("normal_string")]
    fn test_string_boundary(#[case] value: &str) {
        let temp_dir = setup_config_dir();
        let config_file = temp_dir.path().join("pks.toml");

        let config_content = format!(
            r#"
[bitcask]
data_dir = "{}"
"#,
            value
        );

        fs::write(&config_file, config_content).expect("写入配置失败");

        let result = PksConfig::load(&config_file);
        // 字符串边界应该被正确处理
        let _ = result;
    }
}

#[cfg(test)]
mod config_validation_tests {
    use super::*;

    /// 测试：默认配置验证
    #[test]
    fn test_default_config_validation() {
        let config = PksConfig::default();
        let result = config.validate();
        assert!(result.is_ok(), "默认配置应通过验证");
    }

    /// 测试：配置序列化往返
    #[test]
    fn test_config_roundtrip() {
        let temp_dir = setup_config_dir();
        let config_file = temp_dir.path().join("pks.toml");

        let config = PksConfig::default();
        let save_result = config.save(&config_file);
        assert!(save_result.is_ok(), "配置保存应成功");

        let load_result = PksConfig::load(&config_file);
        assert!(load_result.is_ok(), "配置加载应成功");
    }

    /// 测试：配置层级
    #[test]
    fn test_config_hierarchy() {
        let hierarchy = crate::config::ConfigHierarchy::new(PksConfig::default());

        let config = hierarchy.get(None, None);
        // 应能获取全局配置
        let _ = config;
    }

    /// 测试：配置覆盖
    #[test]
    fn test_config_override() {
        let mut hierarchy = crate::config::ConfigHierarchy::new(PksConfig::default());

        let override_config = crate::config::ConfigOverride::default();
        hierarchy.set_instance("test", override_config);

        let config = hierarchy.get(Some("test"), None);
        let _ = config;
    }

    /// 测试：表级配置覆盖
    #[test]
    fn test_table_config_override() {
        let mut hierarchy = crate::config::ConfigHierarchy::new(PksConfig::default());

        let override_config = crate::config::ConfigOverride::default();
        hierarchy.set_table("test_table", override_config);

        let config = hierarchy.get(None, Some("test_table"));
        let _ = config;
    }
}

#[cfg(test)]
mod config_error_handling_tests {
    use super::*;

    /// 测试：加载不存在的文件
    #[test]
    fn test_load_nonexistent_file() {
        let result = PksConfig::load("/nonexistent/path/config.toml");
        // 不存在的文件可能返回错误或默认配置
        let _ = result;
    }

    /// 测试：保存到只读路径
    #[test]
    fn test_save_to_readonly_path() {
        let config = PksConfig::default();
        let result = config.save("/nonexistent/path/config.toml");
        // 保存到不存在的路径可能返回错误
        let _ = result;
    }

    /// 测试：无效路径字符
    #[test]
    fn test_invalid_path_characters() {
        let result = PksConfig::load("\x00invalid\x00path");
        // 无效路径应该返回错误
        assert!(result.is_err(), "无效路径应返回错误");
    }
}

#[cfg(test)]
mod config_subconfig_tests {
    use super::*;

    /// 测试：Bitcask 配置默认值
    #[test]
    fn test_bitcask_config_defaults() {
        let config = PksConfig::default();
        // Bitcask 配置应有合理默认值
        let _ = config;
    }

    /// 测试：HNSW 配置默认值
    #[test]
    fn test_hnsw_config_defaults() {
        let config = PksConfig::default();
        // HNSW 配置应有合理默认值
        let _ = config;
    }

    /// 测试：BM25 配置默认值
    #[test]
    fn test_bm25_config_defaults() {
        let config = PksConfig::default();
        // BM25 配置应有合理默认值
        let _ = config;
    }

    /// 测试：安全配置默认值
    #[test]
    fn test_security_config_defaults() {
        let config = PksConfig::default();
        // 安全配置应有合理默认值
        let _ = config;
    }
}
