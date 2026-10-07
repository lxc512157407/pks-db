//! dedup_projection_names 回归（OLAP-2026-10-03 修复固化）：
//! 大写 FROM 后接 GROUP BY 双列不得被吞进投影列表。
//! 修复前：预判 c == b'f' 对大写 FROM 失明 → GROUP BY 列被判重追加
//! as __pks_dup2 → ParserError（双列 GROUP BY 全灭）。
use super::*;

#[test]
fn dedup_uppercase_from_group_by_not_swallowed() {
    for sql in [
        "SELECT region, cat, count(*) FROM _t GROUP BY region, cat",
        "SELECT a.region, b.cat, count(*) FROM _t a JOIN _t b ON a.region=b.region GROUP BY a.region, b.cat",
        "SELECT region From _t GROUP BY region",
    ] {
        let out = crate::datafusion::mysql_type_bridge::dedup_projection_names(sql);
        assert_eq!(out, sql, "无重复投影名必须零动作（大写 FROM 失明回归）");
    }
    let dup = "SELECT x AS t, y AS t FROM _t";
    let out = crate::datafusion::mysql_type_bridge::dedup_projection_names(dup);
    assert_ne!(out, dup, "真重复投影名仍应被消重");
    assert!(out.contains("t__2"), "消重后含序号化别名: {out}");
}
