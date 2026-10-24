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

use datafusion::arrow::array::{Array, ListArray};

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

/// ListArray 递归渲染为 PG 数组文本 `{a,b,c}`。
pub fn format_pg_array(array: &dyn Array) -> Option<String> {
    render_list(array)
}

fn render_list(array: &dyn Array) -> Option<String> {
    let list = array
        .as_any()
        .downcast_ref::<ListArray>()?;
    let mut out = String::from("{");
    for i in 0..list.len() {
        if i > 0 {
            out.push(',');
        }
        if list.is_null(i) {
            out.push_str("NULL");
            continue;
        }
        let v = list.value(i);
        if v.data_type().is_nested() {
            out.push_str(&render_list(&v)?);
        } else {
            let fmt = datafusion::arrow::util::display::ArrayFormatter::try_new(
                &v,
                &datafusion::arrow::util::display::FormatOptions::default(),
            )
            .ok()?;
            out.push_str(&quote_element(&fmt.value(0).to_string()));
        }
    }
    out.push('}');
    Some(out)
}

#[cfg(test)]
mod plan70_array_render_tests {
    use super::*;
    use datafusion::arrow::array::{ListArray, StringArray};
    use datafusion::arrow::array::builder::NullBufferBuilder;
    use datafusion::arrow::buffer::OffsetBuffer;
    use datafusion::arrow::datatypes::Field;
    use std::sync::Arc;

    fn list_of(items: Vec<Option<&str>>) -> ListArray {
        let values = StringArray::from(
            items.iter().map(|o| o.unwrap_or("NULL")).collect::<Vec<_>>(),
        );
        let mut offsets = Vec::with_capacity(items.len() + 1);
        for i in 0..=items.len() {
            offsets.push(i as i32);
        }
        let mut nulls = NullBufferBuilder::new(items.len());
        for o in &items {
            nulls.append(o.is_some());
        }
        let field = Field::new_list_field(datafusion::arrow::datatypes::DataType::Utf8, true);
        ListArray::new(
            Arc::new(field),
            OffsetBuffer::new(offsets.into()),
            Arc::new(values),
            nulls.finish(),
        )
    }

    #[test]
    fn plain_and_special_elements() {
        let a = list_of(vec![Some("hello"), Some("world")]);
        assert_eq!(format_pg_array(&a).unwrap(), "{hello,world}");
        let b = list_of(vec![Some("a,b"), Some("")]);
        assert_eq!(format_pg_array(&b).unwrap(), "{\"a,b\",\"\"}");
        let c = list_of(vec![Some("NULL"), Some("x")]);
        assert_eq!(format_pg_array(&c).unwrap(), "{\"NULL\",x}");
        let d = list_of(vec![None, Some("y")]);
        assert_eq!(format_pg_array(&d).unwrap(), "{NULL,y}");
    }
}
