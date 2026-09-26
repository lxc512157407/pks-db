# -*- coding: utf-8 -*-
"""select.rs (1590) → select/ 目录。"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-executor\src\select.rs")
OUT = SRC.parent / "select"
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

def method_span(anchor):
    s = doc_start(r"^    (pub(\(\w+\))?\s+)?(async )?fn\s+%s\b" % re.escape(anchor))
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
        if started and depth <= 0:
            break
        e += 1
    return s, e

def item_span(anchor):
    s = doc_start(r"^(pub(\(\w+\))?\s+)?(async )?fn\s+%s\b" % re.escape(anchor))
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
        if started and depth <= 0:
            break
        e += 1
    return s, e

GROUPS = {
    "select_core.rs": ["clear_plan_cache", "execute_select", "build_query_plan", "resolve_filters", "probe_gsi", "fetch_rows"],
    "select_fast.rs": ["try_arrow_passthrough", "post_process_select", "dedup_128bit"],
    "select_pk.rs": ["try_pk_short_circuit", "try_pk_lookup", "extract_pk_key", "workspace_pk_resolve",
                     "workspace_pk_from_storage", "merge_workspace_rows", "build_row_from_values",
                     "merge_values_into_row", "row_matches"],
    "select_resp.rs": ["empty_select_resp", "row_to_resp", "execute_filtered_scan", "scan_filtered_optimized"],
}
FREE = ["build_region_filter_context", "dsqp_filters_to_filter_group", "value_to_column_value"]
covered = sorted(sp for g in GROUPS.values() for sp in (method_span(a) for a in g))
covered += [item_span(a) for a in FREE]
covered.sort()
impl_start = next(i for i, l in enumerate(lines) if l.startswith("impl DsqpExecutor {"))
impl_end = next(i for i, l in enumerate(lines) if l.startswith("#[cfg(test)]"))
uncovered = []
for i in range(impl_start, impl_end):
    if re.match(r"^    (pub(\(\w+\))?\s+)?(async )?fn\s", lines[i]):
        if not any(s <= i <= e for s, e in covered):
            uncovered.append((i, lines[i].strip()[:50]))
if uncovered:
    raise RuntimeError("漏方法: %s" % uncovered[:10])
print("对账通过：%d 项全覆盖" % len(covered))

def span(a, b):
    return "\n".join(lines[a:b])

def pub_crate_methods(t):
    return re.sub(r"^    fn ", r"    pub(crate) fn ", t, flags=re.M)

OUT.mkdir(exist_ok=True)
HDR = "use super::*;\n"
B_TESTS = impl_end

DECL = """
// ===== 模块拆分（2026-09-26，自原 1590 行单文件按层拆出）=====
// SELECT 主流程（execute_select/plan/filters/gsi/fetch）
mod select_core;
// 快路径（Arrow 直通/后处理/去重）
mod select_fast;
// PK 点查与 workspace 合并族
mod select_pk;
// 响应组装与过滤扫描
mod select_resp;

pub(crate) use select_core::*;
pub(crate) use select_fast::*;
pub(crate) use select_pk::*;
pub(crate) use select_resp::*;

#[cfg(test)]
mod select_filter_tests;
#[cfg(test)]
mod select_e2e_tests;
#[cfg(test)]
mod select_dedup_tests;
#[cfg(test)]
mod select_more_tests;
#[cfg(test)]
mod select_extra_tests;
"""
(OUT / "mod.rs").write_text(span(0, impl_start) + DECL, encoding="utf-8")

for name, anchors in GROUPS.items():
    spans = sorted(method_span(a) for a in anchors)
    body = pub_crate_methods("\n\n".join(span(s, e + 1) for s, e in spans))
    (OUT / name).write_text(HDR + "impl DsqpExecutor {\n" + body + "\n}\n", encoding="utf-8")
(OUT / "select_free.rs").write_text(HDR + "\n\n".join(span(s, e + 1) for s, e in sorted(item_span(a) for a in FREE)) + "\n", encoding="utf-8")

# 测试提取
i = B_TESTS
names = ["select_filter_tests", "select_e2e_tests", "select_dedup_tests", "select_more_tests", "select_extra_tests"]
ni = 0
while i < len(lines):
    if lines[i].startswith("#[cfg(test)]"):
        depth = 0
        started = False
        k = i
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
        j = i + 1
        while j < len(lines) and (lines[j].strip() == "" or lines[j].startswith("//")):
            j += 1
        m = re.match(r"^mod (\w+) \{$", lines[j])
        name = m.group(1) if m else (names[ni] if ni < len(names) else "tests_%d" % i)
        ls = lines[i : k + 1]
        body = [l for l in ls if not (l.startswith("#[cfg(test)]") or l.startswith("mod %s {" % name))]
        while body and body[-1].strip() == "":
            body.pop()
        if body and body[-1].strip() == "}":
            body.pop()
        ded = []
        for l in body:
            st = l.lstrip(" ")
            ind = len(l) - len(st)
            ded.append(" " * max(ind - 4, 0) + st + "\n")
        (OUT / ("%s.rs" % name)).write_text("".join(ded), encoding="utf-8")
        ni += 1
        i = k + 1
        continue
    i += 1

total = 0
for f in sorted(OUT.iterdir()):
    n = f.read_text(encoding="utf-8").count("\n")
    total += n
    print("%5d  %s" % (n, f.name))
print("total:", total, "(orig", len(lines), ")")
