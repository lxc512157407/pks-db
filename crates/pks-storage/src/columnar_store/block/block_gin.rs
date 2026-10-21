//! JSON 键 GIN 倒排（C-2 存储层）——块内每列 metadata，仅内存、随块重建。
//!
//! 与 zone_map 同范式：在 rotate/盘载时按 PK 建，存于 `ColumnBlock.gin`，扫描侧
//! 据 `GinProbe` 探测 posting 得候选 PK 集做行掩码剪枝。不序列化进 `.pax` 块体
//! （随列数据可确定性重建，崩溃恢复无索引丢失风险——最坏仅重建，绝非数据损坏）。
//!
//! GIN 语义（首版，键空间与 PG jsonb GIN jsonb_ops 对齐思路）：
//! - JSON 对象行：索引 top-level 键（`?` 存在性、`@>` 对象包含必要条件）。
//! - JSON 数组行 / 数组列：索引各元素规范串（含嵌套数组递归下钻）。
//! - 标量行：索引自身规范串（`@> '[k]'` 命中标量行）。
//! - 键规范化 = `pks_common::storage_backend::gin_keys_for_row`（建/查单一实现）。
//! - NULL 与解析失败行跳过（探测不到 = 剪掉；UDF 对 NULL 恒不真，方向安全）。

use std::collections::{HashMap, HashSet};

use super::*;
use pks_common::storage_backend::{gin_keys_for_row, GinProbe};
use serde_json::Value as JsonValue;

/// 键(规范化字符串) → 该键出现的行 PK 列表。
///
/// 查询侧据谓词探测键查 `candidate_set` 得候选 PK 集，再与扫描批的 PK 交集做剪枝。
#[derive(Debug, Clone, Default)]
pub struct GinPosting {
    pub key_to_pks: HashMap<String, Vec<i64>>,
}

impl GinPosting {
    pub fn empty() -> Self {
        Self {
            key_to_pks: HashMap::new(),
        }
    }

    /// 从一列值 + 对齐的 PK 序列（按行序）构建。
    pub fn build(values: &[Option<ColumnValue>], pks: &[i64]) -> Self {
        let mut map: HashMap<String, Vec<i64>> = HashMap::new();
        for (i, v) in values.iter().enumerate() {
            let pk = match pks.get(i) {
                Some(p) => *p,
                None => continue,
            };
            if let Some(cv) = v {
                extract_gin_keys(cv, &mut |k: &str| {
                    map.entry(k.to_string()).or_default().push(pk)
                });
            }
        }
        GinPosting { key_to_pks: map }
    }

    /// 探测：`keys` 中任一（all=false）或全部（all=true）键的候选 PK 集。
    ///
    /// 返回 None = 探测键为空（无约束，不剪）。all 语义下任一键缺席 → 空集
    /// （整块可剪）。
    pub fn candidate_set(&self, keys: &[String], all: bool) -> Option<HashSet<i64>> {
        if keys.is_empty() {
            return None;
        }
        let mut iter = keys.iter();
        let first = self.query(iter.next()?).to_vec();
        let mut set: HashSet<i64> = first.into_iter().collect();
        for k in iter {
            let posting = self.query(k);
            if all {
                if posting.is_empty() {
                    return Some(HashSet::new()); // 交集遇空集 = 无候选
                }
                let keep: HashSet<i64> = posting.iter().copied().collect();
                set.retain(|pk| keep.contains(pk));
            } else {
                set.extend(posting.iter().copied());
            }
            if all && set.is_empty() {
                return Some(set);
            }
        }
        Some(set)
    }

    /// 取某键的候选 PK 集（无则空切片）。
    pub fn query(&self, key: &str) -> &[i64] {
        self.key_to_pks
            .get(key)
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }

    pub fn is_empty(&self) -> bool {
        self.key_to_pks.is_empty()
    }
}

impl ColumnBlock {
    /// 构建本列 JSON 键 GIN 倒排（按对齐的 PK 序列）。
    ///
    /// 自动 finalize 确保 data 为 typed buffer。块内第 i 行对应 `pks[i]`。
    pub fn compute_gin(&mut self, pks: &[i64]) {
        if self.row_count == 0 {
            self.gin = Some(GinPosting::empty());
            return;
        }
        if !self.pending.is_empty() {
            self.finalize();
        }
        let mut values: Vec<Option<ColumnValue>> = Vec::with_capacity(self.row_count);
        for i in 0..self.row_count {
            if self.null_bitmap.get(i).copied().unwrap_or(false) {
                values.push(None);
            } else {
                values.push(self.data.get(i));
            }
        }
        let posting = GinPosting::build(&values, pks);
        self.gin = Some(posting);
    }
}

/// 从单个列值抽取 GIN 键：
/// - `Json(bytes)`：解析为 JSON → `gin_keys_for_row`（对象 top 键 / 数组元素
///   下钻 / 标量自身键——与查询探测同一键空间单一实现）。
/// - `Str(s)`：JSON 列盘载解码产物实证是 Str 形态（VarLenBuffer JSON 文本，
///   非专用 Json 变体）——尝试 JSON 解析后走行规则；解析失败按标量自键
///   （保守多查，FilterExec 兜底）。
/// - `List`：数组列物理形态，各元素按 gin 语义规范化（Str 裸内容 / 数值
///   f64 文本 / 嵌套 List 递归）。
/// - 其它类型：不索引（Bytes 解析成功才索引，失败跳过——二进制面不在
///   JSON 谓词服务面，探测不会产出）。
fn extract_gin_keys(cv: &ColumnValue, emit: &mut dyn FnMut(&str)) {
    match cv {
        ColumnValue::Json(b) => {
            if let Ok(v) = serde_json::from_slice::<JsonValue>(b) {
                let mut keys = Vec::new();
                gin_keys_for_row(&v, &mut keys);
                for k in keys {
                    emit(&k);
                }
            }
        }
        ColumnValue::Str(s) => extract_json_text_keys(s, emit),
        ColumnValue::Bytes(b) => {
            if let Ok(t) = std::str::from_utf8(b) {
                extract_json_text_keys(t, emit);
            }
        }
        ColumnValue::List(items) => {
            for it in items {
                extract_list_elem_keys(it, emit);
            }
        }
        _ => {}
    }
}

/// JSON 文本键抽取（Str/Bytes 通道共用）：解析成功走 `gin_keys_for_row`
/// 单一实现；解析失败按标量字符串自键（`? 'k'` / `@> '["k"]'` 对裸串行
/// 的必要条件覆盖，方向安全：多查不少查）。
fn extract_json_text_keys(s: &str, emit: &mut dyn FnMut(&str)) {
    match serde_json::from_str::<JsonValue>(s) {
        Ok(v) => {
            let mut keys = Vec::new();
            gin_keys_for_row(&v, &mut keys);
            for k in keys {
                emit(&k);
            }
        }
        Err(_) => emit(s),
    }
}

/// `List` 元素的 GIN 键（与 `gin_keys_for_row` 同语义的 ColumnValue 形态）：
/// 字符串裸内容 / 数值 f64 文本 / 布尔字面串；嵌套 List 递归下钻
/// （深包含必要条件）+ 自身紧凑串；JSON 元素走完整行规则。
fn extract_list_elem_keys(cv: &ColumnValue, emit: &mut dyn FnMut(&str)) {
    match cv {
        ColumnValue::Str(s) => emit(s),
        ColumnValue::I64(n) => emit(&format!("{n}")),
        ColumnValue::F64(f) if f.is_finite() => emit(&format!("{f}")),
        ColumnValue::Bool(b) => emit(&b.to_string()),
        ColumnValue::Json(b) => {
            if let Ok(v) = serde_json::from_slice::<JsonValue>(b) {
                let mut keys = Vec::new();
                gin_keys_for_row(&v, &mut keys);
                for k in keys {
                    emit(&k);
                }
            }
        }
        ColumnValue::List(inner) => {
            // 嵌套数组：紧凑串自身 + 递归（与 gin_keys_for_row Array 分支对称）
            if let Ok(v) = list_to_json(inner) {
                emit(&serde_json::to_string(&v).unwrap_or_default());
                let mut keys = Vec::new();
                gin_keys_for_row(&v, &mut keys);
                for k in keys {
                    emit(&k);
                }
            }
        }
        _ => {} // Null/Decimal 等元素：UDF 标量匹配面之外，不索引
    }
}

/// List → JsonValue::Array（嵌套下钻复用 gin_keys_for_row 单一实现）。
fn list_to_json(items: &[ColumnValue]) -> Result<JsonValue, ()> {
    let mut arr = Vec::with_capacity(items.len());
    for it in items {
        arr.push(match it {
            ColumnValue::Str(s) => JsonValue::String(s.clone()),
            ColumnValue::I64(n) => JsonValue::Number((*n).into()),
            ColumnValue::F64(f) => serde_json::Number::from_f64(*f)
                .map(JsonValue::Number)
                .ok_or(())?,
            ColumnValue::Bool(b) => JsonValue::Bool(*b),
            ColumnValue::Null => JsonValue::Null,
            ColumnValue::Json(b) => serde_json::from_slice(b).map_err(|_| ())?,
            ColumnValue::List(inner) => list_to_json(inner)?,
            _ => return Err(()),
        });
    }
    Ok(JsonValue::Array(arr))
}

/// 供扫描侧探测（`GinProbe.keys` 已在识别层按 `gin_canonical_key` 规范化，
/// 与本函数建出的键空间字面一致——单一实现在 pks-common）。
pub(crate) fn probe_candidate_pks(
    posting: &GinPosting,
    probe: &GinProbe,
) -> Option<HashSet<i64>> {
    posting.candidate_set(&probe.keys, probe.all)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_top_level_keys_indexed() {
        let mut col = ColumnBlock::new();
        col.push(ColumnValue::Json(br#"{"a":1,"b":2}"#.to_vec()));
        col.push(ColumnValue::Json(br#"{"a":3,"c":4}"#.to_vec()));
        col.push(ColumnValue::Json(br#"{"b":5}"#.to_vec()));
        col.row_count = 3;
        col.finalize();
        col.compute_gin(&[100, 200, 300]);

        let g = col.gin.as_ref().unwrap();
        assert_eq!(g.query("a"), &[100, 200]);
        assert_eq!(g.query("b"), &[100, 300]);
        assert_eq!(g.query("c"), &[200]);
        assert_eq!(g.query("zzz"), &[] as &[i64]);
    }

    #[test]
    fn json_array_elements_indexed() {
        let mut col = ColumnBlock::new();
        col.push(ColumnValue::Json(br#"[1,2,3]"#.to_vec()));
        col.push(ColumnValue::Json(br#"[2,3,4]"#.to_vec()));
        col.row_count = 2;
        col.finalize();
        col.compute_gin(&[11, 22]);

        let g = col.gin.as_ref().unwrap();
        // 数值元素 f64 域规范串（format!("{}", 1.0) = "1"）——25 与 25.0 同键
        assert_eq!(g.query("1"), &[11]);
        assert_eq!(g.query("2"), &[11, 22]);
        assert_eq!(g.query("3"), &[11, 22]);
        assert_eq!(g.query("4"), &[22]);
    }

    #[test]
    fn string_scalar_row_self_keyed() {
        let mut col = ColumnBlock::new();
        col.push(ColumnValue::Json(br#""k""#.to_vec()));
        col.push(ColumnValue::Json(br#"25"#.to_vec()));
        col.row_count = 2;
        col.finalize();
        col.compute_gin(&[1, 2]);
        let g = col.gin.as_ref().unwrap();
        // 标量行自身即键：? 'k' / @> '[25]' 的必要条件覆盖
        assert_eq!(g.query("k"), &[1]);
        assert_eq!(g.query("25"), &[2]);
    }

    #[test]
    fn null_and_parse_failure_skipped() {
        let mut col = ColumnBlock::new();
        col.push(ColumnValue::Null);
        col.push(ColumnValue::Json(br#"{"k":1}"#.to_vec()));
        col.push(ColumnValue::Json(b"not-json".to_vec())); // 解析失败 → 跳过
        col.row_count = 3;
        col.finalize();
        col.compute_gin(&[1, 2, 3]);

        let g = col.gin.as_ref().unwrap();
        assert_eq!(g.query("k"), &[2]); // 仅第二行命中
        assert_eq!(g.query("missing"), &[] as &[i64]);
    }

    #[test]
    fn empty_block_yields_empty_posting() {
        let mut col = ColumnBlock::new();
        col.row_count = 0;
        col.compute_gin(&[]);
        assert!(col.gin.as_ref().unwrap().is_empty());
    }

    #[test]
    fn build_from_option_slice_matches() {
        let vals = vec![
            Some(ColumnValue::Json(br#"{"x":true}"#.to_vec())),
            None,
            Some(ColumnValue::Json(br#"{"x":false,"y":1}"#.to_vec())),
        ];
        let pks = [7, 8, 9];
        let g = GinPosting::build(&vals, &pks);
        assert_eq!(g.query("x"), &[7, 9]);
        assert_eq!(g.query("y"), &[9]);
    }

    #[test]
    fn candidate_set_all_any_semantics() {
        let vals = vec![
            Some(ColumnValue::Json(br#"{"a":1,"b":2}"#.to_vec())), // pk 1
            Some(ColumnValue::Json(br#"{"a":3}"#.to_vec())),       // pk 2
            Some(ColumnValue::Json(br#"{"b":4,"c":5}"#.to_vec())), // pk 3
        ];
        let g = GinPosting::build(&vals, &[1, 2, 3]);
        // ?| / Any：任一键
        assert_eq!(
            g.candidate_set(&["a".into(), "c".into()], false),
            Some([1i64, 2, 3].into_iter().collect())
        );
        // ?& / All：全部键（a 且 b → pk 1）
        assert_eq!(
            g.candidate_set(&["a".into(), "b".into()], true),
            Some([1i64].into_iter().collect())
        );
        // All 遇缺席键 → 空集
        assert_eq!(
            g.candidate_set(&["a".into(), "zzz".into()], true),
            Some(HashSet::new())
        );
        // 空探测键 = 无约束
        assert_eq!(g.candidate_set(&[], true), None);
    }

    #[test]
    fn list_column_elements_indexed() {
        let mut col = ColumnBlock::new();
        col.push(ColumnValue::List(vec![
            ColumnValue::Str("red".into()),
            ColumnValue::I64(3),
        ]));
        col.push(ColumnValue::List(vec![ColumnValue::Str("blue".into())]));
        col.row_count = 2;
        col.finalize();
        col.compute_gin(&[10, 20]);
        let g = col.gin.as_ref().unwrap();
        assert_eq!(g.query("red"), &[10]);
        assert_eq!(g.query("blue"), &[20]);
        assert_eq!(g.query("3"), &[10]);
        // 字符串元素裸内容（非带引号 JSON 串）——与 ? 'k' 探测键一致
        assert_eq!(g.query("\"red\""), &[] as &[i64]);
    }
}
