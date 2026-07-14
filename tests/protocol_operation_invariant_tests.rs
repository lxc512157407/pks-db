//! protocol::operation Display⇄FromStr 不变量（铁律 29 阶段 2 加固）
//! 66 变体的穷举往返已在 protocol_operation_validate_tests.rs；本文件测属性：
//! 大小写无关、解析确定性、未知字符串拒绝。protocol 阶段2 后仍需阶段3+4。

use proptest::prelude::*;
use std::str::FromStr;

use pks_db::protocol::operation::DsqpOperation;

/// 覆盖不同形态（单词 / snake_case / 别名）的代表样本。
const SAMPLE: &[&str] = &[
    "select",
    "bulk_insert",
    "vectorsearch", // 注意：Display 规范形式无下划线（vector_search 是别名）
    "graph_add_edge",
    "kg_transitive_closure",
    "diskann_search", // Display 规范形式（disk_ann_search 是别名）
    "auto_embed_config",
    "metrics",
    "create_view",
    "commit",
    "rollback",
    "columnar_aggregate",
];

proptest! {
    /// 不变量 1：大小写无关——大写输入解析后 Display 仍为规范小写形式
    #[test]
    fn case_insensitive_parse_normalizes_to_canonical(i in 0usize..SAMPLE.len()) {
        let canonical = SAMPLE[i];
        let parsed = DsqpOperation::from_str(&canonical.to_uppercase())
            .expect("大写应能解析");
        prop_assert_eq!(parsed.to_string(), canonical);
    }

    /// 不变量 2：解析确定性——相同输入恒得相同结果
    #[test]
    fn parse_is_deterministic(i in 0usize..SAMPLE.len()) {
        let s = SAMPLE[i];
        prop_assert_eq!(
            DsqpOperation::from_str(s).ok(),
            DsqpOperation::from_str(s).ok()
        );
    }

    /// 不变量 3：纯数字字符串必为未知操作 → Err
    #[test]
    fn numeric_string_rejected_as_unknown(n in 0u64..1_000_000_000u64) {
        let s = n.to_string();
        prop_assert!(DsqpOperation::from_str(&s).is_err(), "{} 不应是合法操作", s);
    }
}
