# -*- coding: utf-8 -*-
"""state_machine.rs (1697) → state_machine/ 目录。"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-distributed\src\state_machine.rs")
OUT = SRC.parent / "state_machine"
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
    t = re.sub(r"^    fn ", r"    pub(crate) fn ", t, flags=re.M)
    t = t.replace("super::pax_backend::", "crate::pax_backend::")
    t = t.replace("super::types::", "crate::types::")
    t = t.replace("super::shard_router::", "crate::shard_router::")
    t = t.replace("super::replication::", "crate::replication::")
    t = t.replace("super::wal_entry::", "crate::wal_entry::")
    return t

def seg(a, b):
    return "\n".join(lines[a:b])

OUT.mkdir(exist_ok=True)
HDR = "use super::*;\n"

B_PA = doc_start(r"^pub struct ParallelApplier")
B_SM = doc_start(r"^pub struct PksDbStateMachine")
B_SM_IMPL = doc_start(r"^impl PksDbStateMachine")
B_RAFT = doc_start(r"^impl RaftStateMachine for PksDbStateMachine")
B_TESTS = next(i for i, l in enumerate(lines) if l.startswith("#[cfg(test)]"))

DECL = """
// ===== 模块拆分（2026-09-26，自原 1697 行单文件按层拆出）=====
// 并行 apply 器（含其 RaftStateMachine 实现）
mod parallel_applier;
// PksDbStateMachine 主体与内部方法
mod sm_impl;
// RaftStateMachine trait 实现
mod sm_raft;

pub use parallel_applier::*;
pub use sm_impl::*;
pub(crate) use sm_raft::*;

#[cfg(test)]
mod tests;
"""

(OUT / "mod.rs").write_text(seg(0, B_PA) + "\n" + seg(B_SM, B_SM_IMPL) + "\n" + DECL, encoding="utf-8")
(OUT / "parallel_applier.rs").write_text(HDR + pub_crate(seg(B_PA, B_SM)) + "\n", encoding="utf-8")
(OUT / "sm_impl.rs").write_text(HDR + pub_crate(seg(B_SM_IMPL, B_RAFT)) + "\n", encoding="utf-8")
(OUT / "sm_raft.rs").write_text(HDR + pub_crate(seg(B_RAFT, B_TESTS)) + "\n", encoding="utf-8")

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
        name = m.group(1) if m else "tests_%d" % i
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
        # DECL 无该 mod 名则动态补进 mod.rs
        mp = OUT / "mod.rs"
        mt = mp.read_text(encoding="utf-8")
        if ("mod %s;" % name) not in mt:
            mt = mt.replace("#[cfg(test)]\nmod tests;", "#[cfg(test)]\nmod tests;\n#[cfg(test)]\nmod %s;" % name)
            mp.write_text(mt, encoding="utf-8")
        i = k + 1
        continue
    i += 1


# 后处理：trait impl 块内方法不得带可见性标注
def strip_trait_impl_vis(path):
    ls = path.read_text(encoding="utf-8").split(chr(10))
    out = []
    in_trait = 0
    for l in ls:
        if re.match(r"^impl \w+ for ", l):
            in_trait = 1
        if in_trait:
            l = re.sub(r"^    pub\(crate\) (async )?fn ", r"    \1fn ", l)
            d = l.count("{") - l.count("}")
            if d > 0:
                in_trait += d
            elif l.strip() == "}" and in_trait == 1:
                in_trait = 0
            else:
                in_trait += d if d < 0 else 0
        out.append(l)
    path.write_text(chr(10).join(out), encoding="utf-8")

for f in OUT.iterdir():
    if f.name != "mod.rs":
        strip_trait_impl_vis(f)

total = 0
for f in sorted(OUT.iterdir()):
    n = f.read_text(encoding="utf-8").count("\n")
    total += n
    print("%5d  %s" % (n, f.name))
print("total:", total, "(orig", len(lines), ")")
