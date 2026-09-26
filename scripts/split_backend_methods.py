# -*- coding: utf-8 -*-
"""backend_methods.rs (954) 二次拆分：扫描族/rotate 族/批量写入族。"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-storage\src\pax_backend\backend_helpers\backend_methods.rs")
OUT = SRC.parent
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


def span_end(start):
    depth = 0
    started = False
    k = start
    while k < len(lines):
        b = balance(lines[k])
        depth += b
        if b != 0:
            started = True
        if started and depth <= 0:
            break
        k += 1
    return k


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


def seg(a, b):
    return "\n".join(lines[a:b])


GROUPS = {
    "scans.rs": ["do_scan", "do_scan_projected", "do_scan_filtered", "do_scan_filtered_projected",
                 "do_scan_raw", "do_scan_range", "scan_bitcask", "scan_projected_bitcask",
                 "scan_filtered_bitcask", "scan_filtered_projected_bitcask", "scan_raw_bitcask",
                 "scan_raw_fmt_bitcask", "scan_range_bitcask", "merge_rows_by_key", "merge_raw_by_key"],
    "rotate.rs": ["rotate_hot_to_cold", "rotate_hot_to_cold_force", "rotate_hot_to_cold_inner",
                  "spawn_hot_region_cleanup", "key_safe_to_delete", "rotate_all_hot_to_cold",
                  "rotate_all_hot_to_cold_force"],
    "recluster.rs": ["register_binary_blocks", "drop_duplicate_rows_in_blocks", "recluster_table",
                     "register_fallback_rows", "bulk_insert_columnar", "bulk_insert_typed"],
    "txn.rs": ["save_txn_snapshot", "do_rollback", "zone_map_of", "touch_heat", "is_table_hot"],
}


def _span_of(a):
    s = doc_start(r"^    (pub(\(\w+\))?\s+)?(async )?fn\s+%s\b" % re.escape(a))
    return s, span_end(s)


covered = sorted(sp for g in GROUPS.values() for sp in (_span_of(a) for a in g))
impl_start = next(i for i, l in enumerate(lines) if l.startswith("impl PaxBackend {"))
# 找真正 impl 闭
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
            uncovered.append((i, lines[i].strip()[:50]))
if uncovered:
    raise RuntimeError("漏方法: %s" % uncovered[:8])
print("对账通过：%d 方法全覆盖" % len(covered))


def span(a, b):
    return "\n".join(lines[a:b])


HDR = "use super::*;\n"
# 头部 = 文件 0 行到 impl 前（use super::*）
(OUT / "scans.rs").write_text(HDR + "impl PaxBackend {" + chr(10) + chr(10).join(span(s, e + 1) for s, e in sorted(_span_of(a) for a in GROUPS["scans.rs"])) + chr(10) + "}" + chr(10), encoding="utf-8")
(OUT / "rotate.rs").write_text(HDR + "impl PaxBackend {" + chr(10) + chr(10).join(span(s, e + 1) for s, e in sorted(_span_of(a) for a in GROUPS["rotate.rs"])) + chr(10) + "}" + chr(10), encoding="utf-8")
(OUT / "recluster.rs").write_text(HDR + "impl PaxBackend {" + chr(10) + chr(10).join(span(s, e + 1) for s, e in sorted(_span_of(a) for a in GROUPS["recluster.rs"])) + chr(10) + "}" + chr(10), encoding="utf-8")
(OUT / "txn.rs").write_text(HDR + "impl PaxBackend {" + chr(10) + chr(10).join(span(s, e + 1) for s, e in sorted(_span_of(a) for a in GROUPS["txn.rs"])) + chr(10) + "}" + chr(10), encoding="utf-8")
SRC.unlink()

# mod.rs 补声明
mp = OUT / "mod.rs"
mt = mp.read_text(encoding="utf-8")
mt = mt.replace("pub(crate) use backend_methods::*;",
                "mod recluster;\nmod rotate;\nmod scans;\nmod txn;\n\npub(crate) use recluster::*;\npub(crate) use rotate::*;\npub(crate) use scans::*;\npub(crate) use txn::*;")
mp.write_text(mt, encoding="utf-8")

for f in [OUT / "scans.rs", OUT / "rotate.rs", OUT / "recluster.rs", OUT / "txn.rs"]:
    txt = f.read_text(encoding="utf-8")
    bal = 0
    for ln in txt.split("\n"):
        if ln.strip():
            bal += balance(ln)
    assert bal == 0, "%s balance=%d" % (f.name, bal)
    print("%5d  %s" % (txt.count("\n"), f.name))
print("balanced")
