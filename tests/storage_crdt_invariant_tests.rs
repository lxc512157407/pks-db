//! storage::crdt_merge 不变量测试（铁律 29 阶段 2 加固）
//! proptest ≥3：CRDT 合并的幂等性、与副本 ID 无关、数字字段取 max、深嵌套不 panic。

use proptest::prelude::*;
use serde_json::{Value, json};

use pks_db::storage::crdt::merge_data;

#[test]
fn merge_number_field_takes_maximum() {
    // 经典 G-Counter 语义：数字字段取较大值
    let mut local = json!({"a": 3, "b": 9});
    let remote = json!({"a": 7, "b": 2});
    let merged = merge_data(&mut local, &remote, "r");
    assert_eq!(merged, json!({"a": 7, "b": 9}));
}

proptest! {
    /// 不变量 1：merge(x, x) == x —— 幂等性（CRDT 收敛基石）
    #[test]
    fn merge_is_idempotent(nums in proptest::collection::vec(0u64..1000, 0..6)) {
        // Arrange：构造纯数字对象
        let mut obj = serde_json::Map::new();
        for (i, n) in nums.iter().enumerate() {
            obj.insert(format!("k{}", i), json!(n));
        }
        let v = Value::Object(obj);
        let mut a = v.clone();

        // Act
        let merged = merge_data(&mut a, &v, "r");

        // Assert
        prop_assert_eq!(merged, v);
    }

    /// 不变量 2：结果与 replica_id 无关（_replica_id 未参与计算）
    #[test]
    fn merge_independent_of_replica_id(nums in proptest::collection::vec(0u64..1000, 1..5)) {
        let mut remote = serde_json::Map::new();
        for (i, n) in nums.iter().enumerate() {
            remote.insert(format!("k{}", i), json!(*n));
        }
        let remote_v = Value::Object(remote);

        let mut a1 = Value::Object(serde_json::Map::new());
        let mut a2 = Value::Object(serde_json::Map::new());
        let r1 = merge_data(&mut a1, &remote_v, "replica_alpha");
        let r2 = merge_data(&mut a2, &remote_v.clone(), "replica_beta");

        prop_assert_eq!(r1, r2);
    }

    /// 不变量 3：数字字段合并 = max(local, remote)
    #[test]
    fn merge_number_field_yields_max(nums in proptest::collection::vec(0u64..1000, 1..6)) {
        let mut local = serde_json::Map::new();
        let mut remote = serde_json::Map::new();
        let mut expected = serde_json::Map::new();
        for (i, n) in nums.iter().enumerate() {
            let l = n / 2; // local <= remote(n)
            local.insert(format!("k{}", i), json!(l));
            remote.insert(format!("k{}", i), json!(*n));
            expected.insert(format!("k{}", i), json!(l.max(*n)));
        }
        let mut local_v = Value::Object(local);
        let merged = merge_data(&mut local_v, &Value::Object(remote), "r");
        prop_assert_eq!(merged, Value::Object(expected));
    }

    /// 不变量 4：任意深嵌套不 panic（深度上限 32 保护）
    #[test]
    fn merge_deep_nesting_never_panics(depth in 33u32..48) {
        let mut local = Value::Null;
        let mut remote = Value::Null;
        for _ in 0..depth {
            local = json!({"k": local});
            remote = json!({"k": remote});
        }
        // Act：不 panic 即通过（深度限制生效）
        let _ = merge_data(&mut local, &remote, "r");
    }
}
