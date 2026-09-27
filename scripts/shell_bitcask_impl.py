"""bitcask_backend/backend_impl.rs 抽壳（shell_trait_impl 的 Bitcask 版，字符串状态机版）。"""
import pathlib
import re
import sys
sys.path.insert(0, str(pathlib.Path(__file__).parent))
from str_strip import make_stripper

sl = make_stripper()

SRC = pathlib.Path("src/bitcask_backend/backend_impl.rs")
OUT = pathlib.Path("src/bitcask_backend/backend_impl")

raw = SRC.read_text(encoding="utf-8").replace("\r\n", "\n")
lines = raw.split("\n")
N = len(lines)


def body_end(open_line):
    depth = 0
    started = False
    for k in range(open_line, N):
        s = sl(lines[k])
        depth += s.count("{") - s.count("}")
        if "{" in s:
            started = True
        if started and depth == 0:
            return k
    raise SystemExit("no close")


def item_start(idx):
    j = idx
    while j > 0 and lines[j - 1].strip().startswith(("///", "//", "#[")):
        j -= 1
    return j


impl_line = next(i for i, l in enumerate(lines) if l.strip() == "impl StorageBackend for BitcaskBackend {")
trait_close = body_end(impl_line)

methods = []
i = impl_line + 1
while i < trait_close:
    m = re.match(r"^\s{4}(?:pub )?(?:async )?fn (\w+)", lines[i])
    if not m:
        i += 1
        continue
    name = m.group(1)
    st = item_start(i)
    sig_lines = []
    j = i
    open_line = None
    while j < N:
        s = sl(lines[j])
        sig_lines.append(lines[j])
        if "{" in s:
            open_line = j
            break
        j += 1
    en = body_end(open_line)
    sig_text = "\n".join(sig_lines)
    pm = re.search(r"fn \w+(?:<[^>]*>)?\(([^)]*)\)", sig_text, re.S)
    params = pm.group(1) if pm else ""
    parts, d2, cur = [], 0, ""
    for ch in params:
        if ch in "<(":
            d2 += 1
        elif ch in ">)":
            d2 -= 1
        if ch == "," and d2 == 0:
            parts.append(cur)
            cur = ""
        else:
            cur += ch
    if cur.strip():
        parts.append(cur)
    args = []
    for p in parts:
        p = p.strip()
        if not p or p in ("&self", "&mut self", "self"):
            continue
        args.append(p.split(":")[0].strip().replace("mut ", "").strip() if ":" in p else p)
    methods.append({"name": name, "sig": sig_text, "doc": lines[st:i], "args": args,
                    "body": lines[open_line + 1:en]})
    i = en + 1

print("methods:", len(methods))

WRITE = {"insert", "insert_many", "insert_binary", "insert_many_binary", "replace_binary",
         "update", "update_binary", "update_atomic", "delete", "delete_binary"}


def dom(n):
    if n in WRITE:
        return "write"
    if n.startswith(("scan", "count", "get")):
        return "read"
    if n in ("open", "create_table", "drop_table", "as_any"):
        return "ddl"
    return "admin"


shell = []
impls = {}
for m in methods:
    call = ", ".join(m["args"])
    sig = m["sig"].rstrip()
    if sig.endswith("{"):
        sig = sig[:-1].rstrip()
    tgt = f"Self::{m['name']}__shell({call})" if "self" not in sig else f"self.{m['name']}__shell({call})"
    shell.append("\n".join(m["doc"] + [sig + " {", f"        {tgt}", "    }"]))
    isig = m["sig"].replace(f"fn {m['name']}(", f"pub(crate) fn {m['name']}__shell(", 1).rstrip()
    if isig.endswith("{"):
        isig = isig[:-1].rstrip()
    impls.setdefault(dom(m["name"]), []).append(
        "\n".join([isig + " {", "\n".join(m["body"]).rstrip(), "    }"]))

use_end = max(i for i, l in enumerate(lines[:impl_line]) if l.startswith("use "))
use_block = "\n".join(lines[:use_end + 1])
OUT.mkdir(exist_ok=True)
for dname, entries in impls.items():
    (OUT / f"{dname}.rs").write_text(
        f"//! {dname} 域方法体（自 backend_impl.rs 抽壳下沉，1:1）。\n\n{use_block}\n\nimpl BitcaskBackend {{\n\n"
        + "\n\n".join(entries) + "\n}\n", encoding="utf-8")

# 原文件测试块名（外置声明沿用原文）
tail_decl = "\n#[cfg(test)]\nmod bitcask_backend_tests;\n"

SRC.write_text("\n".join(lines[:use_end + 1]).rstrip() + "\n\n"
               + "impl StorageBackend for BitcaskBackend {\n" + "\n\n".join(shell) + "\n}\n\n"
               + "".join(f"mod {d};\n" for d in impls)
               + tail_decl, encoding="utf-8")
print("shelled:", len(shell), {d: len(e) for d, e in impls.items()})
