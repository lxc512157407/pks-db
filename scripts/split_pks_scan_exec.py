# -*- coding: utf-8 -*-
"""pks_scan_exec.rs (1553) → pks_scan_exec/ 目录。"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-datafusion\src\pks_scan_exec.rs")
OUT = SRC.parent / "pks_scan_exec"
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

def pub_crate(t):
    t = re.sub(r"^(fn|struct|enum|const|static|type) ", r"pub(crate) \1 ", t, flags=re.M)
    return t

def seg(a, b):
    return "\n".join(lines[a:b])

OUT.mkdir(exist_ok=True)
HDR = "use super::*;\n"

B_T2 = doc_start(r"^enum ScanSource")
B_T3 = doc_start(r"^pub struct PksScanExec")
B_IMPL = doc_start(r"^impl PksScanExec")
B_FMT = doc_start(r"^impl fmt::Debug for PksScanExec")
B_EXEC = doc_start(r"^impl ExecutionPlan for PksScanExec")
B_IMPL2 = doc_start(r"^impl PksScanExec", B_EXEC + 10)
B_OWN = doc_start(r"^fn owner_prune_chunk")
B_TESTS = next(i for i, l in enumerate(lines) if l.startswith("#[cfg(test)]"))
print("bounds:", B_T2, B_T3, B_IMPL, B_FMT, B_EXEC, B_IMPL2, B_OWN, B_TESTS)

# impl PksScanExec(105-277) 方法是否需拆？172 行 OK 单文件
DECL = """
// ===== 模块拆分（2026-09-26，自原 1553 行单文件按层拆出）=====
// 扫描源枚举与构造（impl PksScanExec 第一块）
mod scan_source;
// Debug/DisplayAs
mod scan_fmt;
// ExecutionPlan trait 实现
mod exec_plan;
// 第二 impl 块（辅助构造/投影）与 owner 剪枝
mod scan_helper;

pub(crate) use exec_plan::*;
pub(crate) use scan_fmt::*;
pub(crate) use scan_helper::*;
pub(crate) use scan_source::*;

#[cfg(test)]
mod scan_exec_tests;
#[cfg(test)]
mod scan_exec_deep_tests;
#[cfg(test)]
mod scan_more_tests;
"""
# 测试 mod 名动态化：先收集
TEST_MODS = []

(OUT / "mod.rs").write_text(seg(0, B_T2) + DECL, encoding="utf-8")
(OUT / "scan_source.rs").write_text(HDR + pub_crate(seg(B_T2, B_FMT)) + "\n", encoding="utf-8")
(OUT / "scan_fmt.rs").write_text(HDR + seg(B_FMT, B_EXEC) + "\n", encoding="utf-8")
(OUT / "exec_plan.rs").write_text(HDR + seg(B_EXEC, B_IMPL2) + "\n", encoding="utf-8")
(OUT / "scan_helper.rs").write_text(HDR + pub_crate(seg(B_IMPL2, B_TESTS)) + "\n", encoding="utf-8")

# tests 提取
i = B_TESTS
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
        name = m.group(1) if m else ("tests_%d" % i)
        TEST_MODS.append(name)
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
        i = k + 1
        continue
    i += 1

# mod.rs 重写：追加实际测试声明
dyn = "\n".join("#[cfg(test)]\nmod %s;" % m for m in TEST_MODS)
mp = OUT / "mod.rs"
mt = mp.read_text(encoding="utf-8")
import re as _re
mt = _re.sub(r"#[cfg\(test\)]\nmod scan_exec_tests;\n#\[cfg\(test\)\]\nmod scan_exec_deep_tests;\n#\[cfg\(test\)\]\nmod scan_more_tests;", dyn, mt)
mp.write_text(mt, encoding="utf-8")

total = 0
for f in sorted(OUT.iterdir()):
    n = f.read_text(encoding="utf-8").count("\n")
    total += n
    print("%5d  %s" % (n, f.name))
print("total:", total, "(orig", len(lines), ")")
