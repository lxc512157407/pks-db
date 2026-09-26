# -*- coding: utf-8 -*-
"""migration_scheduler.rs (1001) → migration_scheduler/ 目录。"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-datafusion\src\migration_scheduler.rs")
OUT = SRC.parent / "migration_scheduler"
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


def pub_crate(t):
    t = re.sub(r"^(fn|struct|enum|const|static|type) ", r"pub(crate) \1 ", t, flags=re.M)
    t = re.sub(r"^async fn ", r"pub(crate) async fn ", t, flags=re.M)
    return t


def seg(a, b):
    return "\n".join(lines[a:b])


B_ENTITY = doc_start(r"^fn schedules_entity_def")
B_CRUD = doc_start(r"^pub fn create_schedule")
B_CRON = doc_start(r"^pub fn cron_match")
B_SCHED = doc_start(r"^pub fn start_scheduler")
B_CODEC = doc_start(r"^fn hash_key")
B_TESTS = next(i for i, l in enumerate(lines) if l.startswith("#[cfg(test)]"))
print("bounds: entity=%d crud=%d cron=%d sched=%d codec=%d tests=%d" % (
    B_ENTITY, B_CRUD, B_CRON, B_SCHED, B_CODEC, B_TESTS))

OUT.mkdir(exist_ok=True)
HDR = "use super::*;\n"

DECL = """
// ===== 模块拆分（2026-09-26，自原 1001 行单文件按层拆出）=====
// ScheduleRule 类型 + 实体定义
mod rule_entity;
// CRUD（create/get/list/delete/update + trigger + webhook）
mod crud;
// cron 表达式解析与匹配
mod cron;
// 调度循环（start_scheduler/tick/trigger_from_schedule）
mod scheduler_loop;
// 序列化（rule_to_values/values_to_rule/hash_key）
mod codec;

pub use cron::*;
pub(crate) use codec::*;
pub(crate) use crud::*;
pub(crate) use rule_entity::*;
pub(crate) use scheduler_loop::*;
"""

(OUT / "mod.rs").write_text(seg(0, B_ENTITY) + DECL, encoding="utf-8")
(OUT / "rule_entity.rs").write_text(HDR + pub_crate(seg(B_ENTITY, B_CRUD)) + "\n", encoding="utf-8")
(OUT / "crud.rs").write_text(HDR + pub_crate(seg(B_CRUD, B_CRON)) + "\n", encoding="utf-8")
(OUT / "cron.rs").write_text(HDR + pub_crate(seg(B_CRON, B_SCHED)) + "\n", encoding="utf-8")
(OUT / "scheduler_loop.rs").write_text(HDR + pub_crate(seg(B_SCHED, B_CODEC)) + "\n", encoding="utf-8")
(OUT / "codec.rs").write_text(HDR + pub_crate(seg(B_CODEC, B_TESTS)) + "\n", encoding="utf-8")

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
