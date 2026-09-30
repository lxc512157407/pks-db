//! PAX 系统列旁车（`<table>.pax.sys`）——`$vector*` 等的冷层耐久载体。
//!
//! 背景：PAX 列存块（`PaxBlock` = keys/columns/deleted/bloom）**无「非 schema
//! 字段」落点**，`$vector` 这类 AI 原生系统列无法进位置列。运行期由 `PaxTable`
//! 的 `system_values` sidecar 承载（崩溃恢复经 WAL replay 的 `insert_row`/
//! `update_row` 重建），但 `save()`/`save_incremental()` 会把热区强制旋转并
//! `wal_checkpoint()`（截断 WAL）——此后重启只剩 `.pax` 基线，系统列必须另有
//! 落点。本模块即该落点：与 `.pax` 同目录、同 basename 的独立旁车文件。
//!
//! 设计取舍（docs/design/vector-durability.md §6.2/§11-2）：
//! - **独立文件而非 `.pax` 尾段**：v1.13 已裁决 v5 盘上格式「TLV 尾段终结」，
//!   不复活尾段；旁车对既有 v5 编码器/解码器**零侵入**，旧读者完全忽略之。
//! - **仅非空时写**：非向量表/空表不产生 `.sys` 文件 → 既有字节布局与文件集
//!   零变化（§6.2「保持非向量行字节兼容」）。系统列清空时删除残留旁车，
//!   保证 `.sys` 与 `.pax` 语义一致（不出现「已删向量被旁车复活」）。
//! - **JSON 形态**：`{ "<row_key>": { "<sys_col>": <json_value> } }`。复用
//!   `CompactValue::to_json_value` / `pks_common::value::extract_system_columns`
//!   完成 `Vector(Box<[f32]>)` ↔ JSON 数组的**逐位无损**往返（f32→f64→f32 精确），
//!   与 bitcask 行值 envelope 的系统段解码口径一致。

use serde_json::{Map, Value};
use std::io::Write;
use std::path::{Path, PathBuf};

/// 由 `.pax` 路径推导同 basename 的系统列旁车路径：`<table>.pax` → `<table>.pax.sys`。
pub fn sys_sidecar_path(pax_path: &Path) -> PathBuf {
    PathBuf::from(format!("{}.sys", pax_path.display()))
}

/// 把表的系统列 sidecar 落盘为 `<table>.pax.sys`（仅非空时写；空则清理残留）。
///
/// 原子写（tmp → fsync → rename）保证崩溃时旁车要么是完整旧版、要么完整新版。
pub fn flush_system_values_to_file(
    table: &super::super::super::pax_table::PaxTable,
    pax_path: &Path,
) -> std::io::Result<()> {
    let sys_path = sys_sidecar_path(pax_path);
    if table.system_values.is_empty() {
        // 无系统列：删除可能残留的旧旁车（表曾被写过向量、后清空）。
        if sys_path.exists() {
            let _ = std::fs::remove_file(&sys_path);
        }
        return Ok(());
    }

    // 组装 JSON 根对象：row_key -> { sys_col -> value }
    let mut root = Map::with_capacity(table.system_values.len());
    for (key, cols) in &table.system_values {
        let mut obj = Map::with_capacity(cols.len());
        for (name, cv) in cols {
            obj.insert(name.clone(), cv.to_json_value());
        }
        root.insert(key.to_string(), Value::Object(obj));
    }
    let bytes = serde_json::to_vec(&Value::Object(root)).map_err(std::io::Error::other)?;

    pks_common::io_util::pks_atomic_write_stream(&sys_path, |w| {
        w.write_all(&bytes)?;
        w.flush()
    })
}

/// 从 `<table>.pax.sys` 旁车加载系统列到内存表（打开路径，与 `flush_*` 对称）。
///
/// 缺失/损坏一律**静默跳过**（旁车是可选的耐久增强：缺失时崩溃恢复仍可由 WAL
/// replay 兜底；损坏时不应阻断整库打开）。返回加载到的行数供诊断。
///
/// **完整性守卫（恒开）**：旁车条目对应 key 必须仍在 `.pax` 基线内，否则视为
/// 陈旧（行已删）丢弃，防「已删向量经旁车幽灵复活」。旁车与 `.pax` 由
/// `save()`/`save_incremental()` 同批原子写，正常情形下 key 集合一致；守卫只在
/// 异常（如 .pax 被外部回退、旁车残留）时兜底。
///
/// 注：`open_path_lazy` 不加载旁车——lazy baseline 行仅在 `lazy_sources` 中按需
/// 流式暴露（`ColumnarChunk`），无行级 `Row` 访问面，旁车内容无处挂载（见
/// backend_persist.rs 对应注释）。
pub fn load_system_values_from_file(
    table: &mut super::super::super::pax_table::PaxTable,
    pax_path: &Path,
) -> std::io::Result<usize> {
    let sys_path = sys_sidecar_path(pax_path);
    if !sys_path.exists() {
        return Ok(0);
    }
    let bytes = std::fs::read(&sys_path)?;
    let root: Value = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(
                table = %table.table_name,
                path = %sys_path.display(),
                error = %e,
                "PAX system column sidecar parse failed, skipped (WAL replay covers)"
            );
            return Ok(0);
        }
    };
    let Some(obj) = root.as_object() else {
        return Ok(0);
    };
    let mut loaded = 0usize;
    for (key_str, cols_val) in obj {
        let Ok(key) = key_str.parse::<i64>() else {
            continue;
        };
        let Some(cols_obj) = cols_val.as_object() else {
            continue;
        };
        // 复用与写入漏斗同一转换：JSON 数组 → CompactValue::Vector（逐位无损）。
        let cols_json: std::collections::HashMap<String, Value> = cols_obj
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let sys = pks_common::value::extract_system_columns(&cols_json);
        if sys.is_empty() {
            continue;
        }
        // 完整性：key 必须仍存在于 `.pax` 基线（不存在 = 陈旧行，丢弃防幽灵）。
        if table.get(key).is_none() {
            continue;
        }
        table.system_values.insert(key, sys);
        loaded += 1;
    }
    Ok(loaded)
}

#[cfg(test)]
mod sys_sidecar_tests {
    use super::*;
    use crate::pax_backend::PaxTable;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use std::collections::HashMap;

    fn ent() -> EntityDef {
        EntityDef {
            table_name: "t".into(),
            cluster_by: None,
            fields: vec![
                FieldDef {
                    name: "key".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "name".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
            ..Default::default()
        }
    }

    fn row_with_vec(key: i64, vec: Vec<f32>) -> HashMap<String, Value> {
        HashMap::from([
            ("key".to_string(), Value::from(key)),
            ("name".to_string(), Value::from(format!("v{key}"))),
            (
                "$vector".to_string(),
                serde_json::to_value(vec).unwrap(),
            ),
        ])
    }

    fn row_plain(key: i64) -> HashMap<String, Value> {
        HashMap::from([
            ("key".to_string(), Value::from(key)),
            ("name".to_string(), Value::from(format!("v{key}"))),
        ])
    }

    /// 旁车往返：`$vector` 写入 → 落盘 → 载入 → 逐位还原（f32 精确）。
    #[test]
    fn sidecar_roundtrip_vector_bit_exact() {
        let dir = tempfile::tempdir().unwrap();
        let pax = dir.path().join("t.pax");
        let want = vec![1.0f32, 2.0, 3.5, -4.25];

        let mut a = PaxTable::new(&ent());
        a.insert_row(7, row_with_vec(7, want.clone()));
        assert_eq!(a.system_values.len(), 1, "写侧应抽取系统列进 sidecar");
        // 位置数组不受污染（$vector 不进 field_names/values）
        assert_eq!(a.field_names.len(), 2, "系统列不得进入 field_names");
        flush_system_values_to_file(&a, &pax).unwrap();
        assert!(sys_sidecar_path(&pax).exists(), "非空系统列应产生 .pax.sys");

        let mut b = PaxTable::new(&ent());
        b.insert_row(7, row_plain(7)); // 同 key 位置行（基线），供存在性守卫命中
        let loaded = load_system_values_from_file(&mut b, &pax).unwrap();
        assert_eq!(loaded, 1);
        match b.system_values.get(&7).unwrap().get("$vector").unwrap() {
            pks_common::value::CompactValue::Vector(v) => {
                assert_eq!(&v[..], &want[..], "旁车往返必须逐位无损")
            }
            other => panic!("应还原为 CompactValue::Vector，得到 {other:?}"),
        }
    }

    /// 空系统列：清理残留旁车（防"已删向量经旁车复活"）。
    #[test]
    fn empty_system_values_removes_stale_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let pax = dir.path().join("t.pax");

        let mut a = PaxTable::new(&ent());
        a.insert_row(1, row_with_vec(1, vec![0.5, 0.5]));
        flush_system_values_to_file(&a, &pax).unwrap();
        let sys_path = sys_sidecar_path(&pax);
        assert!(sys_path.exists());

        // 整行覆盖为无系统列 → 旁车应被清除
        let mut b = PaxTable::new(&ent());
        b.insert_row(1, row_plain(1));
        assert!(b.system_values.is_empty());
        flush_system_values_to_file(&b, &pax).unwrap();
        assert!(!sys_path.exists(), "系统列清空后应删除残留旁车");
    }

    /// 守卫：旁车条目对应 key 已不在基线（行被删）→ 丢弃，不复活幽灵。
    #[test]
    fn stale_key_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let pax = dir.path().join("t.pax");

        let mut a = PaxTable::new(&ent());
        a.insert_row(9, row_with_vec(9, vec![1.0, 0.0]));
        flush_system_values_to_file(&a, &pax).unwrap();

        // 新表未含 key=9 的位置行 → 守卫应丢弃（旁车残留不得复活已删行）
        let mut b = PaxTable::new(&ent());
        assert_eq!(load_system_values_from_file(&mut b, &pax).unwrap(), 0);
        assert!(b.system_values.is_empty(), "陈旧 key 应被守卫丢弃");

        // 同 key 位置行存在 → 正常载入
        let mut c = PaxTable::new(&ent());
        c.insert_row(9, row_plain(9));
        assert_eq!(load_system_values_from_file(&mut c, &pax).unwrap(), 1);
        assert!(c.system_values.contains_key(&9));
    }
}

