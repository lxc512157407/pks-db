//! b49r_line7_repro_tests（自 mysql_type_bridge.rs 内联块外置，内容 1:1）。

#[cfg(test)]
use super::rewrite_bit_arith_text_sql;

/// varbinary.slt 7 行复现（无 FROM 语句 hex 算术）。
#[test]
fn varbinary_7_repro() {
    let cols: Vec<String> = vec![];
    let out = rewrite_bit_arith_text_sql("select 0x31+1,concat(0x31)+1,-0xf;", &cols);
    eprintln!("L7={out}");
    assert!(!out.contains("0x"), "hex 必须全部 CONV 化: {out}");
}
