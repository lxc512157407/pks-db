# -*- coding: utf-8 -*-
"""translator.rs (1647) → translator/ 目录。"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-sql-compat\src\translator.rs")
OUT = SRC.parent / "translator"
lines = SRC.read_text(encoding="utf-8").split("\n")

def doc_start(pat_str, from_=0):
    pat = re.compile(pat_str)
    idx = next(i for i, l in enumerate(lines) if i >= from_ and pat.match(l))
    s = idx
    while s > 0:
        prev = lines[s - 1].strip()
        if prev.startswith("///") or prev.startswith("#[") or prev.startswith("//"):
            s -= 1
        else:
            break
    return s

def find_item(anchor):
    s = doc_start(r"^(pub(\(\w+\))?\s+)?(async )?(fn|struct|enum|const|static|type)\s+%s\b" % re.escape(anchor))
    depth = 0
    started = False
    e = s
    while e < len(lines):
        if lines[e].strip().startswith("//"):
            e += 1
            continue
        depth += lines[e].count("{") - lines[e].count("}")
        if "{" in lines[e]:
            started = True
        if not started and lines[e].rstrip().endswith(";"):
            break
        if started and depth <= 0:
            break
        e += 1
    return s, e

def slice_items(anchors):
    spans = sorted(find_item(a) for a in anchors)
    for (s1, e1), (s2, e2) in zip(spans, spans[1:]):
        if e1 >= s2:
            raise RuntimeError("overlap %d-%d vs %d-%d" % (s1, e1, s2, e2))
    return "\n\n".join("\n".join(lines[s : e + 1]) for s, e in spans) + "\n"

OUT.mkdir(exist_ok=True)
HDR = "use super::*;\n"

B_TYPE = 15          # sql_data_type_to_field_type doc 起点（0-based，验证于下方锚点）
B_TYPE = doc_start(r"^pub fn sql_data_type_to_field_type")
B_ENTRY = doc_start(r"^pub fn translate_statement_to_dsqp\b")
B_SELECT = doc_start(r"^fn translate_select\b")
B_TESTS = next(i for i, l in enumerate(lines) if l.startswith("#[cfg(test)]"))

GROUPS = {
    "translate_select.rs": ["translate_select", "extract_projection", "extract_pagination",
                            "extract_order_by", "expr_to_u64"],
    "translate_dml.rs": ["translate_insert", "translate_update", "translate_delete",
                         "extract_table_from_table_with_joins", "extract_table_from_table_factor",
                         "extract_target_column", "extract_values_from_query",
                         "MAX_INSERT_ROWS", "MAX_LIMIT", "OFFSET_ONLY_LIMIT"],
}
covered = sorted(sp for g in GROUPS.values() for sp in (find_item(a) for a in g))
covered += [find_item(a) for a in ["translate_statement_to_dsqp", "translate_statement_to_dsqp_with_schema",
                                   "extract_object_name", "insert_table_name", "delete_table_name",
                                   "extract_ident_from_object_name",
                                   "sql_data_type_to_field_type", "interval_fields_slug",
                                   "exact_number_to_decimal"]]
covered.sort()
uncovered = []
for i in range(B_ENTRY, B_TESTS):
    if re.match(r"^(pub(\(\w+\))?\s+)?(async )?fn\s", lines[i]):
        if not any(s <= i <= e for s, e in covered):
            uncovered.append((i, lines[i].strip()[:50]))
if uncovered:
    raise RuntimeError("漏项: %s" % uncovered[:10])
print("对账通过：%d 项全覆盖" % len(covered))

DECL = """
// ===== 模块拆分（2026-09-26，自原 1647 行单文件按层拆出）=====
// SQL 类型 → PKS FieldType 映射
mod type_map;
// 入口：translate_statement_to_dsqp(_with_schema) 与表名提取
mod entry;
// SELECT 家族（投影/分页/排序）
mod translate_select;
// DML 家族（INSERT/UPDATE/DELETE/VALUES）
mod translate_dml;

pub use entry::*;
pub use type_map::*;
pub(crate) use translate_dml::*;
pub(crate) use translate_select::*;

#[cfg(test)]
mod tests;
"""

(OUT / "mod.rs").write_text("\n".join(lines[0:15]) + "\n" + DECL, encoding="utf-8")
(OUT / "type_map.rs").write_text(HDR + slice_items(["sql_data_type_to_field_type", "interval_fields_slug",
                                                    "exact_number_to_decimal"]), encoding="utf-8")
(OUT / "entry.rs").write_text(HDR + slice_items(["translate_statement_to_dsqp",
                                                 "translate_statement_to_dsqp_with_schema",
                                                 "extract_object_name", "insert_table_name",
                                                 "delete_table_name", "extract_ident_from_object_name"]),
                              encoding="utf-8")
for name, anchors in GROUPS.items():
    (OUT / name).write_text(HDR + slice_items(anchors), encoding="utf-8")

# tests 提取（B_TESTS 起，内嵌 mod tests）
depth = 0
started = False
k = B_TESTS
while k < len(lines):
    if lines[k].strip().startswith("//"):
        k += 1
        continue
    depth += lines[k].count("{") - lines[k].count("}")
    if "{" in lines[k]:
        started = True
    if started and depth <= 0:
        break
    k += 1
ls = lines[B_TESTS : k + 1]
body = [l for l in ls if not (l.startswith("#[cfg(test)]") or l.startswith("mod tests {"))]
while body and body[-1].strip() == "":
    body.pop()
if body and body[-1].strip() == "}":
    body.pop()
ded = []
for l in body:
    st = l.lstrip(" ")
    ind = len(l) - len(st)
    ded.append(" " * max(ind - 4, 0) + st + "\n")
(OUT / "tests.rs").write_text("".join(ded), encoding="utf-8")

total = 0
for f in sorted(OUT.iterdir()):
    n = f.read_text(encoding="utf-8").count("\n")
    total += n
    print("%5d  %s" % (n, f.name))
print("total:", total, "(orig", len(lines), ")")
