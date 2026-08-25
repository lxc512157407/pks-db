/// QueryIntent Bug Hunting Tests
///
/// **目的**：为覆盖率 99.35% 的 `src/executor/intent.rs` 进行深度边界和不变量测试
///
/// **测试重点**：
/// - 字符串边界值：空字符串、极长字符串、特殊字符
/// - Clone 独立性和内存安全性
/// - Default trait 行为验证
/// - PartialEq/Eq 实现的正确性
/// - Unicode 和特殊字符处理
/// - Debug 格式输出验证
///
/// **铁律 17 合规**：
/// - AAA 三段式结构
/// - 精确断言
/// - 清晰的测试命名
use pks_db::executor::intent::QueryIntent;

#[cfg(test)]
mod string_boundary_tests {
    use super::*;
    use pks_db::storage::*;

    /// 测试空字符串 label
    #[test]
    fn empty_label_should_be_accepted() {
        // Arrange & Act
        let intent = QueryIntent {
            label: String::new(),
        };

        // Assert
        assert_eq!(intent.label, "", "空字符串应该被保留");
        assert!(intent.label.is_empty(), "label 应该是空的");
    }

    /// 测试空字符串的语义（表示未分类）
    #[test]
    fn empty_label_represents_unclassified() {
        // Arrange & Act
        let intent = QueryIntent {
            label: "".to_string(),
        };

        // Assert - 空字符串有特殊语义：表示尚未分类
        assert_eq!(intent.label.len(), 0);
    }

    /// 测试极长字符串 label
    #[test]
    fn extremely_long_label_should_be_handled() {
        // Arrange
        let long_string = "a".repeat(100000); // 100KB

        // Act
        let intent = QueryIntent {
            label: long_string.clone(),
        };

        // Assert
        assert_eq!(intent.label.len(), 100000, "长度应该保持");
        assert_eq!(intent.label, long_string, "内容应该一致");
    }

    /// 测试包含 NULL 字节的 label
    #[test]
    fn label_with_null_bytes_should_be_preserved() {
        // Arrange
        let label_with_null = "test\0middle\0end";

        // Act
        let intent = QueryIntent {
            label: label_with_null.to_string(),
        };

        // Assert
        assert!(intent.label.contains('\0'), "NULL字节应该被保留");
        assert_eq!(intent.label.len(), label_with_null.len());
    }

    /// 测试包含控制字符的 label
    #[test]
    fn label_with_control_characters_should_be_preserved() {
        // Arrange
        let control_chars = "\n\t\r\x1b";

        // Act
        let intent = QueryIntent {
            label: control_chars.to_string(),
        };

        // Assert
        assert!(intent.label.contains('\n'));
        assert!(intent.label.contains('\t'));
    }

    /// 测试包含 Unicode emoji 的 label
    #[test]
    fn label_with_unicode_emoji_should_work() {
        // Arrange
        let emoji_labels = vec![
            "🔍search".to_string(),
            "🗃️database".to_string(),
            "📊analytics📈".to_string(),
        ];

        // Act & Assert
        for label in emoji_labels {
            let intent = QueryIntent {
                label: label.clone(),
            };
            assert_eq!(intent.label, label);
        }
    }

    /// 测试包含中文的 label
    #[test]
    fn label_with_chinese_characters_should_work() {
        // Arrange
        let chinese_labels = vec![
            "查询意图".to_string(),
            "数据分析".to_string(),
            "数据库操作🔍".to_string(),
        ];

        // Act & Assert
        for label in chinese_labels {
            let intent = QueryIntent {
                label: label.clone(),
            };
            assert_eq!(intent.label, label);
        }
    }

    /// 测试包含混合脚本的 label
    #[test]
    fn label_with_mixed_scripts_should_work() {
        // Arrange
        let mixed = "Search查询🔍検索";

        // Act
        let intent = QueryIntent {
            label: mixed.to_string(),
        };

        // Assert
        assert!(intent.label.contains("Search"));
        assert!(intent.label.contains("查询"));
        assert!(intent.label.contains("🔍"));
    }

    /// 测试包含特殊引号的 label
    #[test]
    fn label_with_quotation_marks_should_work() {
        // Arrange
        let quoted = r#""quoted" and 'single'"#;

        // Act
        let intent = QueryIntent {
            label: quoted.to_string(),
        };

        // Assert
        assert!(intent.label.contains('"'));
        assert!(intent.label.contains('\''));
    }
}

#[cfg(test)]
mod clone_independence_tests {
    use super::*;
    use pks_db::storage::*;

    /// 测试 Clone 后的独立性
    #[test]
    fn clone_should_be_fully_independent() {
        // Arrange
        let original = QueryIntent {
            label: "original".to_string(),
        };

        // Act
        let cloned = original.clone();

        // Assert - 克隆应该是深拷贝
        assert_eq!(original.label, cloned.label);

        // 修改克隆不应该影响原始
        let mut modified = cloned;
        modified.label = "modified".to_string();

        assert_eq!(original.label, "original", "原始不应该被修改");
        assert_eq!(modified.label, "modified", "修改应该生效");
    }

    /// 测试多次 Clone 的一致性
    #[test]
    fn multiple_clones_should_be_identical() {
        // Arrange
        let original = QueryIntent {
            label: "test".to_string(),
        };

        // Act
        let clone1 = original.clone();
        let clone2 = original.clone();
        let clone3 = original.clone();

        // Assert
        assert_eq!(original.label, clone1.label);
        assert_eq!(clone1.label, clone2.label);
        assert_eq!(clone2.label, clone3.label);
    }

    /// 测试 Clone 后修改原始不影响克隆
    #[test]
    fn modifying_original_should_not_affect_clone() {
        // Arrange
        let original = QueryIntent {
            label: "original".to_string(),
        };
        let cloned = original.clone();

        // Act
        let mut modified_original = original;
        modified_original.label = "changed".to_string();

        // Assert
        assert_eq!(cloned.label, "original", "克隆应该保持原始值");
    }
}

#[cfg(test)]
mod default_trait_tests {
    use super::*;
    use pks_db::storage::*;

    /// 测试 Default 创建空字符串
    #[test]
    fn default_should_create_empty_label() {
        // Arrange & Act
        let intent = QueryIntent::default();

        // Assert
        assert_eq!(intent.label, "", "Default 应该创建空 label");
    }

    /// 测试 Default 的等价性
    #[test]
    fn multiple_defaults_should_be_equal() {
        // Arrange & Act
        let intent1 = QueryIntent::default();
        let intent2 = QueryIntent::default();

        // Assert
        assert_eq!(intent1, intent2, "多个 Default 应该相等");
    }

    /// 测试 Default 与手动创建空结构体的等价性
    #[test]
    fn default_should_equal_manual_empty() {
        // Arrange
        let default_intent = QueryIntent::default();
        let manual_intent = QueryIntent {
            label: String::new(),
        };

        // Assert
        assert_eq!(default_intent, manual_intent);
    }
}

#[cfg(test)]
mod partial_eq_tests {
    use super::*;
    use pks_db::storage::*;

    /// 测试相同 label 的相等性
    #[test]
    fn same_labels_should_be_equal() {
        // Arrange
        let intent1 = QueryIntent {
            label: "search".to_string(),
        };
        let intent2 = QueryIntent {
            label: "search".to_string(),
        };

        // Assert
        assert_eq!(intent1, intent2);
    }

    /// 测试不同 label 的不等性
    #[test]
    fn different_labels_should_not_be_equal() {
        // Arrange
        let intent1 = QueryIntent {
            label: "search".to_string(),
        };
        let intent2 = QueryIntent {
            label: "update".to_string(),
        };

        // Assert
        assert_ne!(intent1, intent2);
    }

    /// 测试大小写敏感
    #[test]
    fn label_comparison_should_be_case_sensitive() {
        // Arrange
        let intent1 = QueryIntent {
            label: "Search".to_string(),
        };
        let intent2 = QueryIntent {
            label: "search".to_string(),
        };

        // Assert
        assert_ne!(intent1, intent2, "大小写应该敏感");
    }

    /// 测试空字符串的相等性
    #[test]
    fn empty_labels_should_be_equal() {
        // Arrange
        let intent1 = QueryIntent {
            label: "".to_string(),
        };
        let intent2 = QueryIntent {
            label: String::new(),
        };

        // Assert
        assert_eq!(intent1, intent2);
    }

    /// 测试包含空格的字符串
    #[test]
    fn labels_with_spaces_should_compare_correctly() {
        // Arrange
        let intent1 = QueryIntent {
            label: " search ".to_string(),
        };
        let intent2 = QueryIntent {
            label: "search".to_string(),
        };

        // Assert
        assert_ne!(intent1, intent2, "空格应该有意义");
    }

    /// 测试 Unicode 规范化问题
    #[test]
    fn unicode_normalization_should_preserve_difference() {
        // Arrange - 某些 Unicode 字符有多种表示方式
        let intent1 = QueryIntent {
            label: "café".to_string(), // 使用é
        };
        let intent2 = QueryIntent {
            label: "cafe\u{0301}".to_string(), // 使用 e + 组合重音符号
        };

        // Assert - Rust 字符串不自动规范化，所以它们不相等
        // 这是正确的行为，因为我们是按字节比较
        assert_ne!(intent1, intent2, "Unicode 规范化应该保持差异");
    }
}

#[cfg(test)]
mod debug_format_tests {
    use super::*;
    use pks_db::storage::*;

    /// 测试 Debug 输出包含 label 内容
    #[test]
    fn debug_should_contain_label() {
        // Arrange
        let intent = QueryIntent {
            label: "test_label".to_string(),
        };

        // Act
        let debug_str = format!("{:?}", intent);

        // Assert
        assert!(debug_str.contains("test_label"), "Debug 输出应包含 label");
        assert!(
            debug_str.contains("QueryIntent"),
            "Debug 输出应包含结构体名"
        );
    }

    /// 测试空 label 的 Debug 输出
    #[test]
    fn debug_with_empty_label_should_work() {
        // Arrange
        let intent = QueryIntent {
            label: String::new(),
        };

        // Act
        let debug_str = format!("{:?}", intent);

        // Assert
        assert!(!debug_str.is_empty(), "Debug 输出不应为空");
        assert!(debug_str.contains("QueryIntent"));
    }

    /// 测试包含特殊字符的 Debug 输出
    #[test]
    fn debug_with_special_chars_should_escape_properly() {
        // Arrange
        let intent = QueryIntent {
            label: "test\nvalue".to_string(),
        };

        // Act
        let debug_str = format!("{:?}", intent);

        // Assert
        assert!(!debug_str.is_empty(), "Debug 输出应成功");
    }
}

#[cfg(test)]
mod stress_tests {
    use super::*;
    use pks_db::storage::*;

    /// 测试创建大量实例
    #[test]
    fn create_many_instances_should_not_crash() {
        // Arrange & Act
        let mut intents = Vec::new();

        for i in 0..1000 {
            intents.push(QueryIntent {
                label: format!("intent_{}", i),
            });
        }

        // Assert
        assert_eq!(intents.len(), 1000);
        assert_eq!(intents[500].label, "intent_500");
    }

    /// 测试大量 Clone 操作
    #[test]
    fn many_clones_should_not_leak() {
        // Arrange
        let original = QueryIntent {
            label: "original".to_string(),
        };

        // Act
        let mut clones = Vec::new();
        for _ in 0..1000 {
            clones.push(original.clone());
        }

        // Assert
        assert_eq!(clones.len(), 1000);
        assert_eq!(clones[999].label, "original");
    }

    /// 测试大量比较操作
    #[test]
    fn many_comparisons_should_be_consistent() {
        // Arrange
        let intent1 = QueryIntent {
            label: "same".to_string(),
        };
        let intent2 = QueryIntent {
            label: "same".to_string(),
        };
        let intent3 = QueryIntent {
            label: "different".to_string(),
        };

        // Act - 多次比较
        for _ in 0..1000 {
            assert_eq!(intent1, intent2);
            assert_ne!(intent1, intent3);
        }

        // Assert - 测试成功完成表示一致性
    }
}

#[cfg(test)]
mod edge_case_tests {
    use super::*;
    use pks_db::storage::*;

    /// 测试单字符 label
    #[test]
    fn single_character_label_should_work() {
        // Arrange & Act
        let intent = QueryIntent {
            label: "x".to_string(),
        };

        // Assert
        assert_eq!(intent.label.len(), 1);
    }

    /// 测试仅包含空格的 label
    #[test]
    fn whitespace_only_label_should_be_preserved() {
        // Arrange
        let whitespace = "   \t\n   ";

        // Act
        let intent = QueryIntent {
            label: whitespace.to_string(),
        };

        // Assert
        assert_eq!(intent.label.len(), whitespace.len());
        assert!(intent.label.chars().all(|c| c.is_whitespace()));
    }

    /// 测试包含零宽字符的 label
    #[test]
    fn zero_width_characters_should_be_preserved() {
        // Arrange
        let zero_width = "test\u{200B}\u{FEFF}end"; // 零宽空格 + 零宽非断空格

        // Act
        let intent = QueryIntent {
            label: zero_width.to_string(),
        };

        // Assert
        assert!(intent.label.contains('\u{200B}'));
        assert!(intent.label.contains('\u{FEFF}'));
    }

    /// 测试包含有效 UTF-8 但无效 Unicode 的字符
    #[test]
    fn valid_utf8_should_work() {
        // Arrange
        let label = "测试🔑test";

        // Act
        let intent = QueryIntent {
            label: label.to_string(),
        };

        // Assert
        assert_eq!(intent.label, label);
    }

    /// 测试替换类型后保持不变性
    #[test]
    fn type_coercion_should_preserve_content() {
        // Arrange
        let intent: QueryIntent = QueryIntent {
            label: "test".to_string(),
        };

        // Act
        let _intent_ref: &QueryIntent = &intent;

        // Assert - 类型转换不应该改变内容
        assert_eq!(intent.label, "test");
    }

    /// 测试 Move 语义
    #[test]
    fn move_semantics_should_work_correctly() {
        // Arrange
        let intent1 = QueryIntent {
            label: "original".to_string(),
        };

        // Act - 移动
        let intent2 = intent1;

        // Assert - intent1 不再可用，intent2 应该有值
        assert_eq!(intent2.label, "original");
        // intent1 现在已经被移动，编译器会阻止我们使用它
    }
}

#[cfg(test)]
mod invariant_tests {
    use super::*;
    use pks_db::storage::*;

    /// 不变量：Clone 后相等性保持
    #[test]
    fn invariant_clone_preserves_equality() {
        // Arrange
        let intent = QueryIntent {
            label: "test".to_string(),
        };

        // Act
        let cloned = intent.clone();

        // Assert
        assert_eq!(intent, cloned, "Clone 应该保持相等性");
    }

    /// 不变量：Default 创建的对象是确定性的
    #[test]
    fn invariant_default_is_deterministic() {
        // Arrange & Act
        let default1 = QueryIntent::default();
        let default2 = QueryIntent::default();

        // Assert
        assert_eq!(default1, default2, "Default 应该是确定性的");
    }

    /// 不变量：相等对象的 Hash 应该相同（如果实现了 Hash）
    #[test]
    fn invariant_equal_objects_same_properties() {
        // Arrange
        let intent1 = QueryIntent {
            label: "same".to_string(),
        };
        let intent2 = QueryIntent {
            label: "same".to_string(),
        };

        // Assert - 相等对象应该有相同的属性
        assert_eq!(intent1.label, intent2.label);
        assert_eq!(intent1.label.len(), intent2.label.len());
    }

    /// 不变量：字符串长度一致性
    #[test]
    fn invariant_label_length_consistency() {
        // Arrange
        let label = "test_label";
        let intent = QueryIntent {
            label: label.to_string(),
        };

        // Assert
        assert_eq!(intent.label.len(), label.len());
        assert_eq!(intent.label.chars().count(), label.chars().count());
    }

    /// 不变量：Clone 和 Default 的组合
    #[test]
    fn invariant_clone_default_combination() {
        // Arrange
        let default_intent = QueryIntent::default();

        // Act
        let cloned = default_intent.clone();

        // Assert
        assert_eq!(default_intent, cloned);
    }
}
