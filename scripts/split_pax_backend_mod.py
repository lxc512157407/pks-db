# -*- coding: utf-8 -*-
"""pax_backend/mod.rs → 模块根瘦身 + backend_lifecycle/wal/tiered/persist/delta。

自验证：运行后立即回读各文件做括号平衡断言。
运行前提：mod.rs 必须已用 `git show HEAD:...` 恢复为原版。
"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-storage\src\pax_backend\mod.rs")
OUT = SRC.parent
lines = SRC.read_text(encoding="utf-8").split("\n")
assert len(lines) > 1700, "mod.rs 必须是拆分前的原版（先 git show 恢复）"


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


B_WAL = doc_start(r"^    pub fn wal_is_enabled")
B_TIERED = doc_start(r"^    pub fn save_incremental")
B_PERSIST = doc_start(r"^    pub fn save\(")
B_DELTA = doc_start(r"^fn apply_incremental_delta")
B_DEFAULT = doc_start(r"^impl Default for PaxBackend")
B_T1 = doc_start(r"^#\[cfg\(test\)\]", B_DEFAULT)

IMPL_OPEN_LINE = doc_start(r"^impl PaxBackend")
while lines[IMPL_OPEN_LINE].strip().startswith("//"):
    IMPL_OPEN_LINE += 1

d = 0
started = False
i = IMPL_OPEN_LINE
while i < len(lines):
    if lines[i].strip().startswith("//"):
        i += 1
        continue
    d += lines[i].count("{") - lines[i].count("}")
    if "{" in lines[i]:
        started = True
    if started and d <= 0:
        break
    i += 1
IMPL_CLOSE = i
print("bounds: WAL=%d TIERED=%d PERSIST=%d DELTA=%d DEFAULT=%d T1=%d impl_open=%d impl_close=%d" % (
    B_WAL, B_TIERED, B_PERSIST, B_DELTA, B_DEFAULT, B_T1, IMPL_OPEN_LINE, IMPL_CLOSE))


def seg(a, b):
    return "\n".join(lines[a:b])


def pub_crate(t):
    t = re.sub(r"^(fn|struct|enum|const|static|type) ", r"pub(crate) \1 ", t, flags=re.M)
    # impl 方法私有 → pub(crate)（backend_impl/helpers 等跨文件调用）
    t = re.sub(r"^    fn ", r"    pub(crate) fn ", t, flags=re.M)
    # 层级修正：拆分后子模块 super 少一层
    t = t.replace("super::pax_backend::", "crate::pax_backend::")
    return t


HDR = "use super::*;\n"
IMPL_OPEN_TXT = "impl PaxBackend {\n"
IMPL_CLOSE_TXT = "}\n"

(OUT / "backend_lifecycle.rs").write_text(
    HDR + IMPL_OPEN_TXT + pub_crate(seg(IMPL_OPEN_LINE + 1, B_WAL)) + "\n" + IMPL_CLOSE_TXT, encoding="utf-8")
(OUT / "backend_wal.rs").write_text(
    HDR + IMPL_OPEN_TXT + pub_crate(seg(B_WAL, B_TIERED)) + "\n" + IMPL_CLOSE_TXT, encoding="utf-8")
(OUT / "backend_tiered.rs").write_text(
    HDR + IMPL_OPEN_TXT + pub_crate(seg(B_TIERED, B_PERSIST)) + "\n" + IMPL_CLOSE_TXT, encoding="utf-8")
(OUT / "backend_persist.rs").write_text(
    HDR + IMPL_OPEN_TXT + pub_crate(seg(B_PERSIST, IMPL_CLOSE)) + "\n" + IMPL_CLOSE_TXT, encoding="utf-8")
(OUT / "backend_delta.rs").write_text(
    HDR + pub_crate(seg(IMPL_CLOSE + 1, B_DEFAULT)) + "\n" + seg(B_DEFAULT, B_T1) + "\n", encoding="utf-8")

DECL = """
// ===== 模块拆分（2026-09-26，自原 1815 行 mod.rs 拆出 impl 分族）=====
// PaxBackend 构造/诊断/持久化注入
mod backend_lifecycle;
// WAL 族（append/batch/sync/checkpoint/replay/lsn）
mod backend_wal;
// 分层存储与后台任务（增量保存/TTL 扫描/冷 GC/提升）
mod backend_tiered;
// 快照保存/写入/打开路径/GPU 扫描
mod backend_persist;
// 增量 delta 应用与索引重建 + Default
mod backend_delta;

pub use backend_delta::*;
pub(crate) use backend_lifecycle::*;
pub(crate) use backend_tiered::*;
pub(crate) use backend_wal::*;
"""
mod_rs = seg(0, IMPL_OPEN_LINE) + DECL + seg(B_T1, len(lines))
SRC.write_text(mod_rs, encoding="utf-8")

# ---- 自验证 ----
head = (OUT / "backend_delta.rs").read_text(encoding="utf-8").split("\n")
assert head[1].strip() != "}", "delta 头部孤立括号！"
for name in ["backend_lifecycle.rs", "backend_wal.rs", "backend_tiered.rs", "backend_persist.rs", "backend_delta.rs"]:
    f = OUT / name
    txt = f.read_text(encoding="utf-8")
    n = txt.count("\n")
    bal = 0
    for ln in txt.split("\n"):
        s = ln.strip()
        if s.startswith("//"):
            continue
        bal += s.count("{") - s.count("}")
    assert bal == 0, "%s 括号不平衡 balance=%d" % (name, bal)
    print("%5d  %s  balance=0" % (n, name))
print("mod.rs new lines:", len(mod_rs.split("\n")))
