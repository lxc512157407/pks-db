//! b49_bit_bridge_scope_tests（自 context.rs 内联块外置，内容 1:1）。

#[cfg(test)]
use crate::context::PksSessionContext;
use crate::engine::PksDb;
use crate::entity::{EntityDef, FieldDef, FieldType};
use std::sync::Arc;

fn table(name: &str, a_type: FieldType, extra_bytes_col: bool) -> EntityDef {
    let mut fields = vec![FieldDef {
        name: "pk".into(),
        field_type: FieldType::I64,
        primary_key: true,
        nullable: false,
        ..Default::default()
    }];
    fields.push(FieldDef {
        name: "a".into(),
        field_type: a_type,
        ..Default::default()
    });
    if extra_bytes_col {
        fields.push(FieldDef {
            name: "b".into(),
            field_type: FieldType::Bytes,
            ..Default::default()
        });
    }
    EntityDef {
        table_name: name.into(),
        fields,
        ..Default::default()
    }
}

/// 表 bx 的 a 是 Bytes、表 ni 的 a 是 Int64——同名列冲突时整名跳过
/// 桥接（否则 `select a+0 from ni` 被误桥成 BIN_TO_NUM('123') →
/// NULL，静默错值比报错危险）；无冲突的 Bytes 列 b 不受牵连。
#[test]
fn bit_arith_bridge_skips_ambiguous_column_names() {
    let db = Arc::new(PksDb::open_memory().expect("open"));
    db.create_table(table("bx", FieldType::Bytes, true)).expect("create bx");
    db.create_table(table("ni", FieldType::I64, false)).expect("create ni");
    let c = PksSessionContext::new(&db);
    // 冲突列 a：ni 侧的合法 Int64 算术零动作
    assert_eq!(
        c.rewrite_bit_arith_text("select a+0 from ni"),
        "select a+0 from ni",
        "同名冲突列必须跳过桥接（静默错值防线）"
    );
    // 无冲突 Bytes 列 b：桥正常
    assert_eq!(
        c.rewrite_bit_arith_text("select b+0 from bx"),
        "select BIN_TO_NUM(CAST(b AS TEXT))+0 from bx",
        "无冲突 Bytes 列桥接不受消歧牵连"
    );
}
