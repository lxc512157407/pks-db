# -*- coding: utf-8 -*-
"""verification.rs (1291) → verification/ 目录（词法感知通用拆分）。"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-datafusion\src\verification.rs")
OUT = SRC.parent / "verification"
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


def pub_crate(t):
    t = re.sub(r"^(fn|struct|enum|const|static|type) ", r"pub(crate) \1 ", t, flags=re.M)
    return t


def seg(a, b):
    return "\n".join(lines[a:b])


B_TYPES = 30
B_TYPES = doc_start(r"^pub enum VerificationStatus")
B_MAIN = doc_start(r"^pub async fn verify_migration")
B_PROBE = doc_start(r"^fn probe_target_field_count")
B_COMPARE = doc_start(r"^async fn sample_comparison")
B_NORM = doc_start(r"^fn normalize_row")
B_TESTS = next(i for i, l in enumerate(lines) if l.startswith("#[cfg(test)]"))
print("bounds: types=%d main=%d probe=%d compare=%d norm=%d tests=%d" % (
    B_TYPES, B_MAIN, B_PROBE, B_COMPARE, B_NORM, B_TESTS))

OUT.mkdir(exist_ok=True)
HDR = "use super::*;\n"

DECL = """
// ===== 模块拆分（2026-09-26，自原 1291 行单文件按层拆出）=====
// 报告类型：VerificationStatus/SampleStatus/SampleComparison/VerificationReport
mod report_types;
// 主校验流程 verify_migration
mod verify_main;
// 目标探针/PK 唯一性/null 丢失/行数/schema
mod checks;
// 采样对比（schema/行集/值）
mod sample;
// 行归一化与值对比工具
mod normalize;

pub use report_types::*;
pub use verify_main::*;
pub(crate) use checks::*;
pub(crate) use normalize::*;
pub(crate) use sample::*;
"""

(OUT / "mod.rs").write_text(seg(0, B_TYPES) + DECL, encoding="utf-8")
(OUT / "report_types.rs").write_text(HDR + pub_crate(seg(B_TYPES, B_MAIN)) + "\n", encoding="utf-8")
(OUT / "verify_main.rs").write_text(HDR + seg(B_MAIN, B_PROBE) + "\n", encoding="utf-8")
(OUT / "checks.rs").write_text(HDR + pub_crate(seg(B_PROBE, B_COMPARE)) + "\n", encoding="utf-8")
(OUT / "sample.rs").write_text(HDR + pub_crate(seg(B_COMPARE, B_NORM)) + "\n", encoding="utf-8")
(OUT / "normalize.rs").write_text(HDR + pub_crate(seg(B_NORM, B_TESTS)) + "\n", encoding="utf-8")

i = B_TESTS
names = []
while i < len(lines):
    if lines[i].startswith("#[cfg(test)]"):
        j = i + 1
        while j < len(lines) and (lines[j].strip() == "" or lines[j].startswith("//")):
            j += 1
        m = re.match(r"^mod (\w+) \{$", lines[j])
        name = m.group(1) if m else ("tests_%d" % i)
        k = span_end(i)
        body = []
        for l in lines[i : k + 1]:
            if l.startswith("#[cfg(test)]") or l.startswith("mod %s {" % name):
                continue
            l2 = l.rstrip("\r\n") + "\n"
            st = l2.lstrip(" ")
            ind = len(l2) - len(st)
            body.append(" " * max(ind - 4, 0) + st)
        while body and body[-1].strip() == "":
            body.pop()
        if body and body[-1].strip() == "}":
            body.pop()
        (OUT / ("%s.rs" % name)).write_text("\n".join(body) + "\n", encoding="utf-8")
        names.append(name)
        i = k + 1
        continue
    i += 1

dyn = "\n".join("#[cfg(test)]\nmod %s;" % n for n in names)
mp = OUT / "mod.rs"
mt = mp.read_text(encoding="utf-8").rstrip() + "\n\n" + dyn + "\n"
mp.write_text(mt, encoding="utf-8")

for f in OUT.iterdir():
    txt = f.read_text(encoding="utf-8")
    bal = 0
    for ln in txt.split("\n"):
        bal += balance(ln)
    assert bal == 0, "%s balance=%d" % (f.name, bal)
    print("%5d  %s" % (txt.count("\n"), f.name))
print("all balanced")
