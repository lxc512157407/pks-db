"""backend_impl.rs 抽壳转发：trait impl 变薄壳（签名+一行转发），方法体下沉到固有 impl 域文件。

变换规则（纯机械，方法体零改动）：
- shell:  fn NAME(&self, args) -> Ret { self.NAME__shell(args) }
- impl:   pub(crate) fn NAME__shell(&self, args) -> Ret { <原方法体> }
方法体保持 self. 语义不变；impl PaxBackend 固有块可任意分文件。
"""
import pathlib
import re

SRC = pathlib.Path("src/pax_backend/backend_impl.rs")
OUT = pathlib.Path("src/pax_backend/backend_impl")

STR_RE = re.compile(r'"(?:[^"\\]|\\.)*"')


def strip_literals(line):
    return STR_RE.sub('""', line)


raw = SRC.read_text(encoding="utf-8").replace("\r\n", "\n")
lines = raw.split("\n")
N = len(lines)


def body_end(sig_open_brace_line):
    """从含 { 的行起，字面量感知配对到闭合行（含）。"""
    depth = 0
    started = False
    for k in range(sig_open_brace_line, N):
        s = strip_literals(lines[k])
        cs = s.count("{") - s.count("}")
        depth += cs
        if "{" in s:
            started = True
        if started and depth == 0:
            return k
    raise SystemExit(f"no close from line {sig_open_brace_line}")


def item_start(idx):
    """向上收 doc/attr 行。"""
    j = idx
    while j > 0 and lines[j - 1].strip().startswith(("///", "//", "#[")):
        j -= 1
    return j


# ── 定位 trait impl 块 ──
impl_line = next(i for i, l in enumerate(lines) if l.strip() == "impl StorageBackend for PaxBackend {")
trait_close = body_end(impl_line)

# ── 解析方法 ──
methods = []  # (start, sig_text, args_str, body_lines, name)
i = impl_line + 1
while i < trait_close:
    m = re.match(r"^\s{4}(?:pub )?(?:async )?fn (\w+)", lines[i])
    if not m:
        i += 1
        continue
    name = m.group(1)
    st = item_start(i)
    # 签名文本：从 fn 行到含 { 的行（含该行去掉 { 后的部分）
    sig_lines = []
    j = i
    open_line = None
    while j < N:
        s = strip_literals(lines[j])
        sig_lines.append(lines[j])
        if "{" in s:
            open_line = j
            break
        j += 1
    if open_line is None:
        raise SystemExit(f"no sig open for {name}")
    en = body_end(open_line)
    body = lines[open_line + 1:en]  # 不含开 { 行与闭 } 行
    # 参数：括号内文本
    sig_text = "\n".join(sig_lines)
    pm = re.search(r"fn \w+(?:<[^>]*>)?\(([^)]*)\)", sig_text, re.S)
    params_raw = pm.group(1) if pm else ""
    # 顶层逗号切分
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
        if ":" in p:
            nm = p.split(":")[0].strip().replace("mut ", "").strip()
        else:
            nm = p
        arg_names.append(nm)
    methods.append({
        "start": st, "name": name,
        "sig_open": i, "sig_text": sig_text,
        "attrs_doc": lines[st:i],
        "args": arg_names, "body": body,
    })
    i = en + 1

print("methods parsed:", len(methods))

# ── 域分组 ──
DDL = {"table_generation", "as_any", "open", "create_table", "drop_table", "rename_table",
       "alter_rename_column", "alter_add_column", "inject_entity_graph", "table_has_field"}
WRITE = {"insert", "insert_with_txn", "insert_many", "insert_binary", "next_nopk_keys",
         "insert_binary_with_txn", "replace_binary", "insert_many_binary"}
ADMIN = {"list_tables", "flush", "begin", "commit", "rollback", "pitr_scan_as_of"}
TXN = {"update_with_txn", "update_atomic", "update_atomic_with_txn", "delete_with_txn"}

def domain_of(name):
    if name in DDL:
        return "ddl"
    if name in WRITE:
        return "write"
    if name in ADMIN or name.startswith(("set_", "get_")):
        return "admin"
    if name in TXN:
        return "write"
    return "read"

# ── 生成 shell 与 impl 条目 ──
shell_entries = []
impl_entries = {"ddl": [], "write": [], "read": [], "admin": []}
for m in methods:
    name, args = m["name"], m["args"]
    new_name = name + "__shell"
    call = ", ".join(args)
    # shell：doc/attr 保留 + 原签名（fn 名不变）+ 转发
    shell_sig = m["sig_text"].replace(f"fn {name}(", f"fn {name}(", 1)
    shell_body = f"        self.{new_name}({call})"
    recv = "&mut self" if "&mut self" in m["sig_text"].split("{")[0] else ("self" if re.search(r"\(\s*self\s*[,)]", m["sig_text"].split("{")[0]) else "&self")
    if "self" not in m["sig_text"].split("{")[0]:
        shell_body = f"        Self::{new_name}({call})"
    shell_entries.append("\n".join(m["attrs_doc"] + [shell_sig.rstrip().rstrip("{").strip() + " {", shell_body, "    }"]))
    # impl：签名改名（保留 self），体原样
    impl_sig = m["sig_text"].replace(f"fn {name}(", f"pub(crate) fn {new_name}(", 1)
    impl_sig = impl_sig.rstrip()
    if impl_sig.endswith("{"):
        impl_sig = impl_sig[:-1].rstrip()
    body = "\n".join(m["body"]).rstrip()
    impl_entries[domain_of(name)].append(
        "\n".join([impl_sig + " {", body, "    }"])
    )

# ── 尾部 impl PaxBackend 块定位（trait_close 之后）──
hot_line = next(i for i, l in enumerate(lines) if l.strip() == "impl PaxBackend {")
hot_close = body_end(hot_line)
hot_block = lines[hot_line:hot_close + 1]
tail_after = lines[hot_close + 1:]  # 测试声明等

# ── use 头 ──
use_end = max(i for i, l in enumerate(lines[:impl_line]) if l.startswith("use "))
use_block = "\n".join(lines[:use_end + 1])
sub_use = re.sub(r"^use super::", "use super::super::", use_block, flags=re.M)

OUT.mkdir(exist_ok=True)

for dom, entries in impl_entries.items():
    if not entries:
        continue
    (OUT / f"{dom}.rs").write_text(
        f"//! {dom} 域方法体（自 backend_impl.rs 抽壳下沉，方法体 1:1）。\n\n"
        + sub_use + "\n\nimpl PaxBackend {\n\n" + "\n\n".join(entries) + "\n}\n",
        encoding="utf-8",
    )

# hot.rs：尾部固有块原样（super:: 路径上提一层）
hot_text = "\n".join(hot_block)
hot_text = re.sub(r"super::(?!super)", "super::super::", hot_text)
(OUT / "hot.rs").write_text(
    "//! bitcask 热区/投机列/懒扫描（原 backend_impl.rs 尾部 impl PaxBackend，1:1）。\n\n"
    + sub_use + "\n\n" + hot_text + "\n",
    encoding="utf-8",
)

# mod.rs：头 + 薄壳 + 声明
decls = "\n".join(l for l in tail_after if l.strip())
dom_names = [d for d, e in impl_entries.items() if e] + ["hot"]
(OUT / "mod.rs").write_text(
    use_block + "\n\n"
    + "impl StorageBackend for PaxBackend {\n"
    + "\n\n".join(shell_entries) + "\n}\n\n"
    + "".join(f"mod {d};\n" for d in dom_names) + "\n"
    + decls.rstrip() + "\n",
    encoding="utf-8",
)
SRC.unlink()
print("done. shell methods:", len(shell_entries),
      "| domains:", {d: len(e) for d, e in impl_entries.items()})
