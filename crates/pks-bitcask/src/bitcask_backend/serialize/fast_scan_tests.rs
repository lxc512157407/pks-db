//! fast_scan.rs / row_codec.rs 投影解码补测（基线 46%/48%）
//!
//! 重点：V2/V3 投影解码（fast_scan_values_v2_projected / v3_projected）、
//! deserialize_row_projected_opt 的三分支分派（V2/V3/BINCODE/JSON 回退）。

use crate::bitcask_backend::serialize::fast_scan::{
    fast_scan_values_v2, fast_scan_values_v2_projected, fast_scan_values_v3,
    fast_scan_values_v3_projected,
};
use crate::bitcask_backend::serialize::fast_scan::deserialize_row_projected_opt;
use crate::bitcask_backend::serialize::row_codec::{
    deserialize_row_prepared, deserialize_row_shared, serialize_row_safe, serialize_row_v2,
};
use pks_common::entity::FieldType;
use pks_common::value::CompactValue;
use std::sync::Arc;

fn names2() -> Arc<Vec<String>> {
    Arc::new(vec!["id".to_string(), "v".to_string()])
}

fn types2() -> Vec<FieldType> {
    vec![FieldType::I64, FieldType::String]
}

/// 用 serialize_row_safe 产 V3 字节并剥掉首字节（fast_scan_*_v3 的 data 参数不含格式字节）
fn v3_payload(key: i64, id: i64, v: &str) -> Vec<u8> {
    let row = pks_common::value::Row {
        key,
        field_names: names2(),
        values: vec![CompactValue::I64(id), CompactValue::String(v.to_string())].into(),
     system_values: std::collections::HashMap::new()};
    let full = serialize_row_safe(&row, true); // [V3][key 8B][bitmap 8B][values]
    full[9..].to_vec()
}

/// 同上，V2（serialize_row_v2 产 [V2][key 8B][bitmap 8B][tagged values]）
fn v2_payload(key: i64, id: i64, v: &str) -> Vec<u8> {
    let row = pks_common::value::Row {
        key,
        field_names: names2(),
        values: vec![CompactValue::I64(id), CompactValue::String(v.to_string())].into(),
     system_values: std::collections::HashMap::new()};
    let full = serialize_row_v2(&row, &names2());
    full[9..].to_vec()
}

mod v3_tests {
    use super::*;

    #[test]
    fn v3_roundtrip_basic() {
        let data = v3_payload(5, 42, "hello");
        let row = fast_scan_values_v3(5, &data, &names2(), &types2()).expect("V3 解码失败");
        assert_eq!(row.key, 5);
        assert_eq!(row.values[0], CompactValue::I64(42));
        assert_eq!(row.values[1], CompactValue::String("hello".to_string()));
    }

    /// V3 含 null：bitmap 位 0 的字段解码为 Null
    #[test]
    fn v3_null_fields_decode_as_null() {
        let row = pks_common::value::Row {
            key: 1,
            field_names: names2(),
            values: vec![CompactValue::Null, CompactValue::Null].into(),
         system_values: std::collections::HashMap::new()};
        let full = serialize_row_safe(&row, true);
        let data = &full[9..]; // 剥 format(1B)+key(8B)，bitmap 起
        let decoded = fast_scan_values_v3(1, data, &names2(), &types2()).unwrap();
        let exp: smallvec::SmallVec<[CompactValue; 8]> = vec![CompactValue::Null, CompactValue::Null].into();
        assert_eq!(decoded.values, exp);
    }

    /// 7-🔴-4 核心回归：投影内 NULL 占位。
    /// 源行第 1 列 Null（bitmap 位 0）、第 2 列有值，投影含 Null 列与值列——
    /// 修复前缺占位使 values 与 projected_fn 错位（缺列窜值/类型错配落 null）。
    #[test]
    fn v3_projected_null_padding_keeps_alignment() {
        let row = pks_common::value::Row {
            key: 99,
            field_names: names2(),
            values: vec![CompactValue::Null, CompactValue::String("hello".to_string())].into(),
         system_values: std::collections::HashMap::new()};
        let full = serialize_row_safe(&row, true);
        let data = &full[9..];

        // 形态 1：全列投影（Null 列 + 值列）
        let out = fast_scan_values_v3_projected(99, data, &names2(), &types2(), &[0, 1], &names2())
            .expect("V3 投影失败");
        let exp2: smallvec::SmallVec<[CompactValue; 8]> =
            vec![CompactValue::Null, CompactValue::String("hello".to_string())].into();
        assert_eq!(out.values, exp2, "全列投影：Null 占位对齐");

        // 形态 2：只投影 Null 列 → 单 Null
        let null_fn: Arc<Vec<String>> = Arc::new(vec!["id".to_string()]);
        let out2 = fast_scan_values_v3_projected(99, data, &names2(), &types2(), &[0], &null_fn)
            .expect("V3 投影失败");
        let exp1: smallvec::SmallVec<[CompactValue; 8]> = vec![CompactValue::Null].into();
        assert_eq!(out2.values, exp1, "仅 Null 列投影：占位保留");
    }

    /// 7-🔴-4 V2 侧：NULL 列在投影中压占位
    #[test]
    fn v2_projected_null_padding_keeps_alignment() {
        let row = pks_common::value::Row {
            key: 77,
            field_names: names2(),
            values: vec![CompactValue::Null, CompactValue::String("v2n".to_string())].into(),
         system_values: std::collections::HashMap::new()};
        let full = serialize_row_v2(&row, &names2());
        let data = &full[9..];

        let out = fast_scan_values_v2_projected(77, data, &names2(), &[0, 1], &names2())
            .expect("V2 投影失败");
        let exp: smallvec::SmallVec<[CompactValue; 8]> =
            vec![CompactValue::Null, CompactValue::String("v2n".to_string())].into();
        assert_eq!(out.values, exp, "V2 全列投影：Null 占位对齐");

        let null_fn: Arc<Vec<String>> = Arc::new(vec!["id".to_string()]);
        let out2 = fast_scan_values_v2_projected(77, data, &names2(), &[0], &null_fn)
            .expect("V2 投影失败");
        let exp1: smallvec::SmallVec<[CompactValue; 8]> = vec![CompactValue::Null].into();
        assert_eq!(out2.values, exp1, "V2 仅 Null 列投影：占位保留");
    }

    /// V3 投影：只解码目标列（第 2 列），第 1 列按类型跳字节
    #[test]
    fn v3_projected_single_column() {
        let data = v3_payload(7, 42, "proj");
        let projected_fn: Arc<Vec<String>> = Arc::new(vec!["v".to_string()]);
        let row = fast_scan_values_v3_projected(
            7,
            &data,
            &names2(),
            &types2(),
            &[1],
            &projected_fn,
        )
        .expect("V3 投影失败");
        assert_eq!(row.key, 7);
        assert_eq!(row.field_names, projected_fn);
        let exp: smallvec::SmallVec<[CompactValue; 8]> = vec![CompactValue::String("proj".to_string())].into();
        assert_eq!(row.values, exp);
    }

    /// V3 投影全列
    #[test]
    fn v3_projected_all_columns() {
        let data = v3_payload(8, 1, "all");
        let projected_fn = names2();
        let row = fast_scan_values_v3_projected(
            8,
            &data,
            &names2(),
            &types2(),
            &[0, 1],
            &projected_fn,
        )
        .unwrap();
        let exp: smallvec::SmallVec<[CompactValue; 8]> = vec![CompactValue::I64(1), CompactValue::String("all".to_string())].into();
        assert_eq!(row.values, exp);
    }

    /// V3 投影畸形数据：值区截断 → None
    #[test]
    fn v3_projected_truncated_is_none() {
        let data = v3_payload(1, 1, "truncate-me");
        let projected_fn: Arc<Vec<String>> = Arc::new(vec!["v".to_string()]);
        // data = [bitmap 8B][I64 8B][string 4B len + payload]。
        // 截断到 bitmap 尾/string len 头必须失败；注意 typed 布局允许
        // len 头恰好落在 I64 值字节上的合法解读（歧义截断不算失败）
        for cut in [9, 10, 12] {
            assert!(
                fast_scan_values_v3_projected(1, &data[..cut], &names2(), &types2(), &[1], &projected_fn)
                    .is_none(),
                "截断到 {} 字节应失败",
                cut
            );
        }
    }
}

mod v2_tests {
    use super::*;

    #[test]
    fn v2_roundtrip_basic() {
        let data = v2_payload(3, 33, "v2val");
        let row = fast_scan_values_v2(3, &data, &names2()).expect("V2 解码失败");
        assert_eq!(row.values[0], CompactValue::I64(33));
        assert_eq!(row.values[1], CompactValue::String("v2val".to_string()));
    }

    /// V2 投影：目标列 + 跳过列混合
    #[test]
    fn v2_projected_mixed_targets() {
        let data = v2_payload(2, 22, "mix");
        let projected_fn: Arc<Vec<String>> = Arc::new(vec!["v".to_string()]);
        let row = fast_scan_values_v2_projected(2, &data, &names2(), &[1], &projected_fn)
            .expect("V2 投影失败");
        let exp: smallvec::SmallVec<[CompactValue; 8]> = vec![CompactValue::String("mix".to_string())].into();
        assert_eq!(row.values, exp);
    }

    /// V2 数据过短
    #[test]
    fn v2_too_short_is_none() {
        assert!(fast_scan_values_v2(1, &[], &names2()).is_none());
        assert!(fast_scan_values_v2(1, &[1, 2, 3], &names2()).is_none());
        assert!(fast_scan_values_v2_projected(1, &[1, 2, 3], &names2(), &[0], &names2()).is_none());
    }
}

mod dispatched_tests {
    use super::*;

    /// deserialize_row_prepared：V3 与 V2 各走一遍（schema-aware 扫描主链）
    #[test]
    fn prepared_dispatch_v3_and_v2() {
        let names = names2();
        let types = types2();
        // prepared 面向完整字节（含格式标识），不能喂剥头的 payload
        let row = pks_common::value::Row {
            key: 1,
            field_names: names.clone(),
            values: vec![CompactValue::I64(11), CompactValue::String("p3".to_string())].into(),
         system_values: std::collections::HashMap::new()};
        let v3_full = serialize_row_safe(&row, true);
        let row3 = deserialize_row_prepared(&v3_full, &names, &types).expect("prepared V3 失败");
        assert_eq!(row3.values[0], CompactValue::I64(11));

        let v2_full = serialize_row_v2(&row, &names);
        let row2 = deserialize_row_prepared(&v2_full, &names, &types).expect("prepared V2 失败");
        assert_eq!(row2.values[0], CompactValue::I64(11));
    }

    /// deserialize_row_projected_opt：完整行字节（含格式标识）三分支
    #[test]
    fn projected_opt_dispatch() {
        let names = names2();
        let types = types2();
        let projected_fn: Arc<Vec<String>> = Arc::new(vec!["v".to_string()]);

        // V3 完整行
        let row = pks_common::value::Row {
            key: 1,
            field_names: names2(),
            values: vec![CompactValue::I64(9), CompactValue::String("opt".to_string())].into(),
         system_values: std::collections::HashMap::new()};
        let v3_full = serialize_row_safe(&row, true);
        let out = deserialize_row_projected_opt(&v3_full, &names, &types, &[1], &projected_fn)
            .expect("V3 投影 opt 失败");
        let exp: smallvec::SmallVec<[CompactValue; 8]> = vec![CompactValue::String("opt".to_string())].into();
        assert_eq!(out.values, exp);

        // V2 完整行
        let v2_full = serialize_row_v2(&row, &names);
        let out2 = deserialize_row_projected_opt(&v2_full, &names, &types, &[0], &projected_fn)
            .expect("V2 投影 opt 失败");
        let exp: smallvec::SmallVec<[CompactValue; 8]> = vec![CompactValue::I64(9)].into();
        assert_eq!(out2.values, exp);

        // 空字节
        assert!(deserialize_row_projected_opt(&[], &names, &types, &[0], &projected_fn).is_none());
    }

    /// deserialize_row_shared：BINCODE/JSON 回退分支
    #[test]
    fn shared_fallback_paths() {
        let names = names2();
        // 自描述格式（serialize_row_safe schema=false → FORMAT_BINCODE）
        let row = pks_common::value::Row {
            key: 2,
            field_names: names2(),
            values: vec![CompactValue::I64(5), CompactValue::String("sd".to_string())].into(),
         system_values: std::collections::HashMap::new()};
        let bin_full = serialize_row_safe(&row, false);
        assert_eq!(bin_full[0], 0x01); // FORMAT_BINCODE
        let decoded = deserialize_row_shared(&bin_full, &names).expect("自描述解码失败");
        assert_eq!(decoded.values[0], CompactValue::I64(5));
    }
}
