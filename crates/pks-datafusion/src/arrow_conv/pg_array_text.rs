//! PG 数组文本渲染（plan70 第二刀，2026-10-24）：
//! `any_value(array['hello','world'])` 等数组值出口，PG 语义 = 数组文本
//! `{hello,world}`（花括号、逗号分隔、无空格、元素含特殊字符时双引号包裹）。
//! 此前走 arrow ArrayFormatter 默认 `[hello, world]`（方括号+空格），
//! pg-regress aggregates.slt:40 实锚 expected {hello,world}。
//!
//! 渲染规则（PG array_out 语义，值面）：
//! - NULL 元素 → `NULL`（PG 数组内 NULL 文本）；
//! - 元素为空串/含 `{ } , "` 或大小写敏感 `null` → 双引号包裹 + 内部 `\` 转义；
//! - 嵌套数组 → 递归 `{...}`；
//! - 其余原样。
//!
//! **v2 修复（2026-10-24 晚，本窗口）**：v1 的 `render_list` 对每行子数组只
//! `fmt.value(0)`——单行多元素数组（`array['hello','world']` 的真实 Arrow
//! 形态 = 1 行 × 2 元素子数组）只吐首元素（`{hello}`，aggregates.slt:40
//! 复现实锚）；且 v1 单测夹具是 N 行 × 1 元素（列形态）恰好蒙对
//! （`{hello,world}` 由两行拼成），真形状从未被测。v2 把契约厘清：
//! **输入 = 单行 ListArray（一个数组值，调用方 `slice(row,1)` 后传入）**，
//! 多行输入（列形态）返回 None 交还调用方走 formatter 兜底；元素层递归
//! 遍历子数组全部元素（NULL 元素 → `NULL`）。

use datafusion::arrow::array::{Array, ListArray};
use datafusion::arrow::util::display::{ArrayFormatter, FormatOptions};

/// 单个标量元素的 PG 数组文本化（array_out 引号规则）。
fn quote_element(s: &str) -> String {
    let needs_quote = s.is_empty()
        || s.eq_ignore_ascii_case("null")
        || s.chars()
            .any(|c| matches!(c, '{' | '}' | ',' | '"' | '\\' | ' ' | '\t' | '\n'));
    if needs_quote {
        let mut out = String::with_capacity(s.len() + 2);
        out.push('"');
        for c in s.chars() {
            if c == '"' || c == '\\' {
                out.push('\\');
            }
            out.push(c);
        }
        out.push('"');
        out
    } else {
        s.to_string()
    }
}

/// 单行 ListArray（一个数组值）→ PG 数组文本 `{a,b,c}`。
///
/// 契约：输入必须是**单行** ListArray——runner/pgwire 两侧调用点均先
/// `slice(row, 1)`。多行输入是列形态（N 个数组值），非本函数契约，
/// 返回 None 由调用方落回 arrow formatter（不静默错拼）。
/// NULL 行同理返回 None（调用方已先行按 SQL NULL 处理）。
pub fn format_pg_array(array: &dyn Array) -> Option<String> {
    let list = array.as_any().downcast_ref::<ListArray>()?;
    if list.len() != 1 || list.is_null(0) {
        return None;
    }
    render_elements(list.value(0).as_ref())
}

/// 渲染一个数组值的元素序列（含外围花括号）。
/// - `array` 是 ListArray → 嵌套数组：每行是一个子数组值，递归；
/// - 其余（标量数组）→ 逐元素渲染，NULL 元素 → `NULL`。
fn render_elements(array: &dyn Array) -> Option<String> {
    let mut out = String::from("{");
    if let Some(list) = array.as_any().downcast_ref::<ListArray>() {
        for i in 0..list.len() {
            if i > 0 {
                out.push(',');
            }
            if list.is_null(i) {
                out.push_str("NULL");
                continue;
            }
            out.push_str(&render_elements(list.value(i).as_ref())?);
        }
    } else {
        let fmt = ArrayFormatter::try_new(array, &FormatOptions::default()).ok()?;
        for j in 0..array.len() {
            if j > 0 {
                out.push(',');
            }
            if array.is_null(j) {
                out.push_str("NULL");
                continue;
            }
            out.push_str(&quote_element(&fmt.value(j).to_string()));
        }
    }
    out.push('}');
    Some(out)
}

#[cfg(test)]
mod plan70_array_render_tests {
    use super::*;
    use datafusion::arrow::array::{Int32Array, ListArray, StringArray};
    use datafusion::arrow::buffer::OffsetBuffer;
    use datafusion::arrow::datatypes::{DataType, Field};
    use std::sync::Arc;

    /// 单行 N 元素 ListArray——`array['hello','world']` 等数组表达式的
    /// 真实 Arrow 形态（v1 夹具的 N 行 × 1 元素是列形态，已纠正）。
    /// `items` 的 `None` 必须是真 NULL（Nullable StringArray），
    /// 不能映射成空串——否则 `NULL` 元素渲染断言失去意义。
    fn one_row(items: Vec<Option<&str>>) -> ListArray {
        let values = StringArray::from(items);
        let offsets = OffsetBuffer::new(vec![0i32, values.len() as i32].into());
        let field = Field::new_list_field(DataType::Utf8, true);
        ListArray::new(Arc::new(field), offsets, Arc::new(values), None)
    }

    #[test]
    fn plain_and_special_elements() {
        let a = one_row(vec![Some("hello"), Some("world")]);
        assert_eq!(format_pg_array(&a).unwrap(), "{hello,world}");
        let b = one_row(vec![Some("a,b"), Some("")]);
        assert_eq!(format_pg_array(&b).unwrap(), "{\"a,b\",\"\"}");
        let c = one_row(vec![Some("NULL"), Some("x")]);
        assert_eq!(format_pg_array(&c).unwrap(), "{\"NULL\",x}");
        let d = one_row(vec![None, Some("y")]);
        assert_eq!(format_pg_array(&d).unwrap(), "{NULL,y}");
    }

    /// 空数组 → `{}`（PG `array[]::int[]` 文本）。
    #[test]
    fn empty_array() {
        let values = StringArray::from(Vec::<&str>::new());
        let offsets = OffsetBuffer::new(vec![0i32, 0].into());
        let field = Field::new_list_field(DataType::Utf8, true);
        let a = ListArray::new(Arc::new(field), offsets, Arc::new(values), None);
        assert_eq!(format_pg_array(&a).unwrap(), "{}");
    }

    /// 嵌套（二维）数组：`{{1,2},{3,4}}` 逐层花括号（int4[][] 实锚形态）。
    #[test]
    fn nested_two_dimensional() {
        // 内层（子数组列）：2 行 —— [1,2] 与 [3,4]
        let values = Int32Array::from(vec![1, 2, 3, 4]);
        let inner_field = Field::new_list_field(DataType::Int32, true);
        let child = ListArray::new(
            Arc::new(inner_field),
            OffsetBuffer::new(vec![0i32, 2, 4].into()),
            Arc::new(values),
            None,
        );
        // 外层：单行，其值 = 整个子数组列（二维数组的一个单元格）
        let outer = ListArray::new(
            Arc::new(Field::new_list_field(child.data_type().clone(), true)),
            OffsetBuffer::new(vec![0i32, child.len() as i32].into()),
            Arc::new(child),
            None,
        );
        assert_eq!(format_pg_array(&outer).unwrap(), "{{1,2},{3,4}}");
    }

    /// 契约：多行输入（列形态）→ None，交还调用方 formatter 兜底。
    #[test]
    fn multi_row_is_out_of_contract() {
        // 手工构 2 行 ListArray（values=[a,b]，offsets=[0,1,2]）——
        // `datafusion::arrow::array::concat` 在该版本不存在，直接拼子数组。
        let values = StringArray::from(vec!["a", "b"]);
        let offsets = OffsetBuffer::new(vec![0i32, 1, 2].into());
        let field = Field::new_list_field(DataType::Utf8, true);
        let col = ListArray::new(Arc::new(field), offsets, Arc::new(values), None);
        assert_eq!(col.len(), 2, "夹具确为列形态（2 个数组值）");
        assert!(format_pg_array(&col).is_none());
    }
}
