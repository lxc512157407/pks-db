"""remote_backend/storage_impl/trait_impl.rs 抽壳：与 backend_impl 同款（RemoteShardBackend 版）。"""
import pathlib
import re

SRC = pathlib.Path("src/remote_backend/storage_impl/trait_impl.rs")
OUT = pathlib.Path("src/remote_backend/storage_impl/trait_impl")

STR_RE = re.compile(r'"(?:[^"\\]|\\.)*"')


def sl(line):
    return STR_RE.sub('""', line)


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
    raise SystemExit(f"no close from {open_line}")


def item_start(idx):
    j = idx
    while j > 0 and lines[j - 1].strip().startswith(("///", "//", "#[")):
        j -= 1
    return j


impl_line = next(i for i, l in enumerate(lines) if l.strip() == "impl StorageBackend for RemoteShardBackend {")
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
    body = lines[open_line + 1:en]
    sig_text = "\n".join(sig_lines)
    pm = re.search(r"fn \w+(?:<[^>]*>)?\(([^)]*)\)", sig_text, re.S)
    params_raw = pm.group(1) if pm else ""
    parts, depth2, cur = [], 0, ""
    for ch in params_raw:
        if ch in "<(":
            depth2 += 1
        elif ch in ">)":
            depth2 -= 1
        if ch == "," and depth2 == 0:
            parts.append(cur)
            cur = ""
        else:
            cur += ch
    if cur.strip():
        parts.append(cur)
    arg_names = []
    for p in parts:
        p = p.strip()
        if not p or p in ("&self", "&mut self", "self"):
            continue
        nm = p.split(":")[0].strip().replace("mut ", "").strip() if ":" in p else p
        arg_names.append(nm)
    methods.append({"start": st, "name": name, "sig_text": sig_text,
                    "attrs_doc": lines[st:i], "args": arg_names, "body": body})
    i = en + 1

print("methods:", len(methods))

WRITE = {"insert_binary", "replace_binary", "insert_many_with_txn", "update_binary",
         "update", "update_atomic", "delete_binary", "delete_with_txn"}
DDL = {"open", "create_table", "drop_table", "as_any"}

def domain_of(name):
    if name in WRITE:
        return "write"
    if name in DDL:
        return "ddl"
    if name.startswith(("scan", "count", "get", "list")):
        return "read"
    return "admin"

shell_entries = []
impl_entries = {}
for m in methods:
    name = m["name"]
    new_name = name + "__shell"
    call = ", ".join(m["args"])
    shell_sig = m["sig_text"].rstrip()
    if shell_sig.endswith("{"):
        shell_sig = shell_sig[:-1].rstrip()
    if "self" not in m["sig_text"].split("{")[0]:
        shell_body = f"        Self::{new_name}({call})"
    else:
        shell_body = f"        self.{new_name}({call})"
    shell_entries.append("\n".join(m["attrs_doc"] + [shell_sig + " {", shell_body, "    }"]))
    impl_sig = m["sig_text"].replace(f"fn {name}(", f"pub(crate) fn {new_name}(", 1).rstrip()
    if impl_sig.endswith("{"):
        impl_sig = impl_sig[:-1].rstrip()
    impl_entries.setdefault(domain_of(name), []).append(
        "\n".join([impl_sig + " {", "\n".join(m["body"]).rstrip(), "    }"]))

head = lines[:impl_line]
sub_use = re.sub(r"^use ", "use ", "\n".join(head).rstrip(), flags=re.M)

OUT.mkdir(exist_ok=True)
for dom, entries in impl_entries.items():
    (OUT / f"{dom}.rs").write_text(
        f"//! {dom} 域方法体（自 trait_impl.rs 抽壳下沉，方法体 1:1）。\n\n"
        + sub_use + "\n\nimpl RemoteShardBackend {\n\n" + "\n\n".join(entries) + "\n}\n",
        encoding="utf-8")

decls = "".join(f"mod {d};\n" for d in impl_entries)
SRC.write_text("\n".join(head).rstrip() + "\n\n"
               + "impl StorageBackend for RemoteShardBackend {\n"
               + "\n\n".join(shell_entries) + "\n}\n\n" + decls,
               encoding="utf-8")
print("shelled:", len(shell_entries), "| domains:", {d: len(e) for d, e in impl_entries.items()})
