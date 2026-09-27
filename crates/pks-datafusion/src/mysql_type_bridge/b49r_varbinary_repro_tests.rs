//! b49r_varbinary_repro_tests（自 mysql_type_bridge.rs 内联块外置，内容 1:1）。

#[cfg(test)]
use super::rewrite_bit_arith_text_sql;

/// varbinary.slt 100 行端到端文本桥复现（bitwise 残余 9 条攻坚）。
#[test]
fn varbinary_100_repro() {
    let cols = vec!["b".to_string(), "c".to_string()];
    let sql = "SELECT hex(b & c), hex(b & 0x31393838), b & NULL, hex(b & 0b00000000000000000000000000001011), hex(0x31393838 & b), NULL & b, hex(0b00000000000000000000000000001011 & b) FROM t1;";
    let out = rewrite_bit_arith_text_sql(sql, &cols);
    eprintln!("V100={out}");
    assert!(!out.contains('&'), "位运算必须全部改写到 bytes_bitop: {out}");
}
