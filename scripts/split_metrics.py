# -*- coding: utf-8 -*-
"""pks-obs/monitoring/metrics.rs (800) → metrics/ 目录。"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-obs\src\monitoring\metrics.rs")
OUT = SRC.parent / "metrics"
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


def seg(a, b):
    return "\n".join(lines[a:b])


B_SLOWLOG = doc_start(r"^pub struct SlowQueryRecord")
B_PERF = doc_start(r"^pub struct PerformanceMetrics")
B_SNAP = doc_start(r"^pub struct PerformanceSnapshot")
B_SYS = doc_start(r"^pub struct MonitoringSystem")
B_TESTS = next(i for i, l in enumerate(lines) if l.startswith("#[cfg(test)]"))
print("bounds:", B_SLOWLOG, B_PERF, B_SNAP, B_SYS, B_TESTS)

OUT.mkdir(exist_ok=True)
HDR = "use super::*;\n"
DECL = """
// ===== 模块拆分（2026-09-26，自原 800 行单文件按层拆出）=====
// 慢查询日志（SlowQueryRecord/SlowQueryLog）
mod slow_log;
// 性能计量（PerformanceMetrics/QueryTypeStats + Default）
mod perf_metrics;
// 快照与健康状态类型
mod snapshot;
// MonitoringSystem 主系统
mod monitoring_system;

pub use monitoring_system::*;
pub use perf_metrics::*;
pub use snapshot::*;
pub use slow_log::*;
"""

(OUT / "mod.rs").write_text(seg(0, B_SLOWLOG) + DECL, encoding="utf-8")
(OUT / "slow_log.rs").write_text(HDR + seg(B_SLOWLOG, B_PERF) + "\n", encoding="utf-8")
(OUT / "perf_metrics.rs").write_text(HDR + seg(B_PERF, B_SNAP) + "\n", encoding="utf-8")
(OUT / "snapshot.rs").write_text(HDR + seg(B_SNAP, B_SYS) + "\n", encoding="utf-8")
(OUT / "monitoring_system.rs").write_text(HDR + seg(B_SYS, B_TESTS) + "\n", encoding="utf-8")

i = B_TESTS
names = []
while i < len(lines):
    if lines[i].startswith("#[cfg(test)]"):
        j = i + 1
        while j < len(lines) and (lines[j].strip() == "" or lines[j].startswith("//")):
            j += 1
        m = re.match(r"^mod (\w+) \{$", lines[j])
        name = m.group(1) if m else ("tests_%d" % i)
        depth = 0
        started = False
        kk = i
        while kk < len(lines):
            b = balance(lines[kk])
            depth += b
            if b != 0:
                started = True
            if started and depth <= 0:
                break
            kk += 1
        body = []
        for l in lines[i : kk + 1]:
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
        i = kk + 1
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
        if ln.strip():
            bal += balance(ln)
    assert bal == 0, "%s balance=%d" % (f.name, bal)
    print("%5d  %s" % (txt.count("\n"), f.name))
print("all balanced")
