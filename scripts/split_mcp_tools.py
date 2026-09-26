# -*- coding: utf-8 -*-
"""mcp/server/tools.rs (876) → tools/ 目录。"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-mcp\src\server\tools.rs")
OUT = SRC.parent / "tools"
lines = SRC.read_text(encoding="utf-8").split("\n")


def strip_literals(line):
    out = []
    i = 0
    n = len(line)
    while i < n:
        c = line[i]
        if c == '"':
            out.append('"')
            i += 1
            while i < n:
                if line[i] == "\\" and i + 1 < n:
                    i += 2
                    continue
                if line[i] == '"':
                    out.append('"')
                    i += 1
                    break
                i += 1
            continue
        if c == "'":
            if i + 1 < n and (line[i + 1].isalpha() or line[i + 1] == "_"):
                out.append(c)
                i += 1
                continue
            out.append("'")
            i += 1
            while i < n:
                if line[i] == "\\" and i + 1 < n:
                    i += 2
                    continue
                if line[i] == "'":
                    out.append("'")
                    i += 1
                    break
                i += 1
            continue
        out.append(c)
        i += 1
    return "".join(out)


def balance(line):
    s = strip_literals(line)
    st = s.strip()
    if st.startswith("//"):
        return 0
    return s.count("{") - s.count("}")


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


def _span_of(anchor):
    s = doc_start(r"^    (pub(\(\w+\))?\s+)?(async )?fn\s+%s\b" % re.escape(anchor))
    depth = 0
    started = False
    e = s
    while e < len(lines):
        b = balance(lines[e])
        depth += b
        if b != 0:
            started = True
        if started and depth <= 0:
            break
        e += 1
    return s, e


GROUPS = {
    "tools_entry.rs": ["call_dsqp"],
    "tools_request.rs": ["build_request_v2", "apply_common_optional_fields"],
    "tools_query.rs": ["apply_pagination", "apply_order_by", "parse_sort_direction",
                       "apply_aggregate"],
    "tools_v15.rs": ["apply_dsqp_v15_fields"],
}
covered = sorted(sp for g in GROUPS.values() for sp in (_span_of(a) for a in g))
impl_start = next(i for i, l in enumerate(lines) if l.startswith("impl super::McpServer {"))
d = 0
started = False
k = impl_start
while k < len(lines):
    b = balance(lines[k])
    d += b
    if b != 0:
        started = True
    if started and d <= 0:
        break
    k += 1
impl_end = k
uncovered = []
for i in range(impl_start + 1, impl_end):
    if re.match(r"^    (pub(\(\w+\))?\s+)?(async )?fn\s", lines[i]):
        if not any(s <= i <= e for s, e in covered):
            uncovered.append((i, lines[i].strip()[:40]))
if uncovered:
    raise RuntimeError("漏方法: %s" % uncovered[:8])
print("对账通过：%d 方法" % len(covered))

OUT.mkdir(exist_ok=True)
HDR = "use super::*;\n"
DECL = """
// ===== 模块拆分（2026-09-26，自原 876 行单文件按层拆出）=====
// call_dsqp 主入口
mod tools_entry;
// 请求构建（build_request_v2/公共可选字段）
mod tools_request;
// 查询修饰（分页/排序/聚合）
mod tools_query;
// v1.5 扩展字段
mod tools_v15;
"""

(OUT / "mod.rs").write_text("\n".join(lines[0:impl_start]).rstrip() + "\n" + DECL, encoding="utf-8")


def span_text(s, e):
    return "\n".join(lines[s : e + 1])


for gname, anchors in GROUPS.items():
    body = "\n\n".join(span_text(s, e) for s, e in sorted(_span_of(a) for a in anchors))
    body = re.sub(r"^    fn ", r"    pub(crate) fn ", body, flags=re.M)
    (OUT / gname).write_text(HDR + "impl super::McpServer {\n" + body + "\n}\n", encoding="utf-8")

for f in OUT.iterdir():
    txt = f.read_text(encoding="utf-8")
    bal = 0
    for ln in txt.split("\n"):
        if ln.strip():
            bal += balance(ln)
    assert bal == 0, "%s balance=%d" % (f.name, bal)
    print("%5d  %s" % (txt.count("\n"), f.name))
print("all balanced")
