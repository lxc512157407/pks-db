# -*- coding: utf-8 -*-
"""dispatch.rs (1474) → dispatch/ 目录。"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-executor\src\dispatch.rs")
OUT = SRC.parent / "dispatch"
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

def pub_crate_methods(t):
    return re.sub(r"^    fn ", r"    pub(crate) fn ", t, flags=re.M)

GROUPS = {
    "dispatch_entry.rs": ["execute", "execute_dispatch", "record_on_access", "record_metrics",
                          "execute_pitr_select"],
    "dispatch_gate.rs": ["check_idempotency_and_cache", "verify_entity_table"],
    "dispatch_intent.rs": ["check_intent_gate", "intent_preflight_internal_chain",
                           "intent_pass_stamp_for", "set_gate_match_result", "take_gate_match_result"],
    "dispatch_route.rs": ["route_operation"],
}
covered = sorted(sp for g in GROUPS.values() for sp in (method_span(a) for a in g))
covered.sort()
for (s1, e1), (s2, e2) in zip(covered, covered[1:]):
    if e1 >= s2:
        raise RuntimeError("overlap")
impl_start = next(i for i, l in enumerate(lines) if l.startswith("impl DsqpExecutor {"))
impl_end = next(i for i, l in enumerate(lines) if l.startswith("#[cfg(test)]"))
uncovered = []
for i in range(impl_start, impl_end):
    if re.match(r"^    (pub(\(\w+\))?\s+)?(async )?fn\s", lines[i]):
        if not any(s <= i <= e for s, e in covered):
            uncovered.append((i, lines[i].strip()[:50]))
if uncovered:
    raise RuntimeError("漏方法: %s" % uncovered[:10])
print("对账通过：%d 方法全覆盖" % len(covered))

def span(a, b):
    return "\n".join(lines[a:b])

OUT.mkdir(exist_ok=True)
HDR = "use super::*;\n"
B_TESTS = impl_end

DECL = """
// ===== 模块拆分（2026-09-26，自原 1474 行单文件按层拆出）=====
// 入口分发（execute/execute_dispatch/access 记录/metrics/PITR）
mod dispatch_entry;
// 幂等缓存与实体校验
mod dispatch_gate;
// 意图闸门（intent gate）族
mod dispatch_intent;
// 操作路由
mod dispatch_route;

pub(crate) use dispatch_entry::*;
pub(crate) use dispatch_gate::*;
pub(crate) use dispatch_intent::*;
pub(crate) use dispatch_route::*;

#[cfg(test)]
mod dispatch_tests;
#[cfg(test)]
mod dispatch_gate_tests;
#[cfg(test)]
mod dispatch_more_tests;
#[cfg(test)]
mod dispatch_extra_tests;
"""
(OUT / "mod.rs").write_text(span(0, impl_start) + DECL, encoding="utf-8")
# 自由函数放 mod.rs（在 impl 之前的 23-72 区间自然包含）——span(0, impl_start) 已含 ✓

for name, anchors in GROUPS.items():
    spans = sorted(method_span(a) for a in anchors)
    body = pub_crate_methods("\n\n".join(span(s, e + 1) for s, e in spans))
    (OUT / name).write_text(HDR + "impl DsqpExecutor {\n" + body + "\n}\n", encoding="utf-8")

# 测试提取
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
        # mod.rs 动态补声明
        mp = OUT / "mod.rs"
        mt = mp.read_text(encoding="utf-8")
        if ("mod %s;" % name) not in mt:
            mt = mt.replace("#[cfg(test)]\nmod dispatch_tests;",
                            "#[cfg(test)]\nmod dispatch_tests;\n#[cfg(test)]\nmod %s;" % name)
            mp.write_text(mt, encoding="utf-8")
        i = k + 1
        continue
    i += 1

total = 0
for f in sorted(OUT.iterdir()):
    n = f.read_text(encoding="utf-8").count("\n")
    total += n
    print("%5d  %s" % (n, f.name))
print("total:", total, "(orig", len(lines), ")")
