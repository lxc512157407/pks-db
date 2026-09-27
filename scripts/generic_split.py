# -*- coding: utf-8 -*-
"""通用文件拆分器：impl 分族 + 自由函数分层 + 测试外移。
用法: py scripts/generic_split.py <file.rs> <out_name> <group1=anchor1,anchor2,...> [group2=...] ...
"""
import pathlib, re, sys

def strip_literals(line):
    out = []; i = 0; n = len(line)
    while i < n:
        c = line[i]
        if c == '"':
            out.append('"'); i += 1
            while i < n:
                if line[i] == "\\" and i + 1 < n:
                    i += 2; continue
                if line[i] == '"':
                    out.append('"'); i += 1; break
                i += 1
            continue
        if c == "'":
            if i + 1 < n and (line[i + 1].isalpha() or line[i + 1] == "_"):
                out.append(c); i += 1; continue
            out.append("'"); i += 1
            while i < n:
                if line[i] == "\\" and i + 1 < n:
                    i += 2; continue
                if line[i] == "'":
                    out.append("'"); i += 1; break
                i += 1
            continue
        out.append(c); i += 1
    return "".join(out)

def balance(ln):
    s = strip_literals(ln)
    if s.strip().startswith("//"): return 0
    return s.count("{") - s.count("}")

def doc_start(lines, pat_str, from_=0):
    pat = re.compile(pat_str)
    idx = next((i for i, l in enumerate(lines) if i >= from_ and pat.match(l)), None)
    if idx is None: return None
    s = idx
    while s > 0:
        prev = lines[s - 1].strip()
        if prev.startswith(("///", "#[", "//")): s -= 1
        else: break
    return s

def span_of(lines, anchor, pat_tmpl):
    s = doc_start(lines, pat_tmpl % re.escape(anchor))
    if s is None: return None, None
    depth = 0; started = False; e = s
    while e < len(lines):
        b = balance(lines[e])
        depth += b
        if b != 0: started = True
        if started and depth <= 0: break
        e += 1
    return s, e

def main():
    src_path = pathlib.Path(sys.argv[1])
    out_name = sys.argv[2]
    group_args = sys.argv[3:]  # "file_name=anchor1,anchor2,..."
    
    lines = src_path.read_text(encoding="utf-8").split("\n")
    OUT = src_path.parent / out_name
    OUT.mkdir(exist_ok=True)
    
    impl_type = None
    for l in lines:
        m = re.match(r"^impl (\S+)", l)
        if m:
            impl_type = m.group(1)
            break
    
    groups = {}
    for ga in group_args:
        fname, anchors_str = ga.split("=", 1)
        groups[fname] = [a.strip() for a in anchors_str.split(",")]
    
    B_TESTS = next((i for i, l in enumerate(lines) if l.startswith("#[cfg(test)]")), len(lines))
    
    # 收集全部方法 span 并校验覆盖
    all_spans = []
    method_pat = re.compile(r"^    (pub(\(\w+\))?\s+)?(async )?fn\s")
    free_pat = re.compile(r"^(pub(\(\w+\))?\s+)?(async )?fn\s")
    
    def span_of(anchor, indent="    "):
        s = doc_start(lines, pat_tmpl_fn % (indent, re.escape(anchor)))
        if s is None:
            s = doc_start(lines, pat_tmpl_fn_free % (indent, re.escape(anchor)))
        if s is None: return None, None
        depth = 0; started = False; e = s
        while e < len(lines):
            b = balance(lines[e])
            depth += b
            if b != 0: started = True
            if started and depth <= 0: break
            e += 1
        return s, e
    
    pat_tmpl_fn = "%s(pub(\\(\\w+\\))?\\s+)?(async )?fn\\s+%s\\b"
    pat_tmpl_fn_free = "^(pub(\\(\\w+\\))?\\s+)?(async )?fn\\s+%s\\b"
    
    HDR = "use super::*;\n"
    
    # 分离 impl 方法组 vs 自由函数组
    impl_groups = {}
    free_groups = {}
    for gname, anchors in groups.items():
        for a in anchors:
            s, e = span_of(a, "    ")
            if s is not None:
                impl_groups.setdefault(gname, []).append((a, s, e))
            else:
                s, e = span_of(a, "")
                if s is not None:
                    free_groups.setdefault(gname, []).append((a, s, e))
                else:
                    print(f"WARN: {a} not found in either")
    
    # 写 impl 方法文件
    for gname, items in impl_groups.items():
        spans = sorted((s, e) for _, s, e in items)
        body = "\n\n".join("\n".join(lines[s:e+1]) for s, e in spans)
        body = re.sub(r"^    fn ", r"    pub(crate) fn ", body, flags=re.M)
        impl_hdr = f"impl {impl_type} {{\n" if impl_type else ""
        impl_cls = f"}}\n" if impl_type else ""
        (OUT / gname).write_text(HDR + impl_hdr + body + "\n" + impl_cls, encoding="utf-8")
        print(f"  {gname}: {len(spans)} methods")
    
    # 写自由函数文件
    for gname, items in free_groups.items():
        spans = sorted((s, e) for _, s, e in items)
        body = "\n\n".join("\n".join(lines[s:e+1]) for s, e in spans)
        body = re.sub(r"^(fn|struct|enum|const) ", r"pub(crate) \1 ", body, flags=re.M)
        (OUT / gname).write_text(HDR + body + "\n", encoding="utf-8")
        print(f"  {gname}: {len(spans)} free fns")
    
    # mod.rs
    mod_name = src_path.stem
    mod_rs = src_path.parent / out_name / "mod.rs"
    mod_body = "\n".join(lines[:impl_start_of_file])
    decls = f"\n// ===== 模块拆分（2026-09-26）=====\n"
    for gname in groups:
        mod_name_short = gname.replace(".rs", "")
        decls += f"mod {mod_name_short};\n"
    for gname in groups:
        mod_name_short = gname.replace(".rs", "")
        decls += f"pub(crate) use {mod_name_short}::*;\n"
    mod_rs.write_text(mod_body + "\n" + decls + "\n", encoding="utf-8")
    
    # 测试提取
    names = []
    i = B_TESTS
    while i < len(lines):
        if lines[i].startswith("#[cfg(test)]"):
            j = i + 1
            while j < len(lines) and (lines[j].strip() == "" or lines[j].startswith("//")):
                j += 1
            m = re.match(r"^mod (\w+) \{$", lines[j])
            name = m.group(1) if m else (f"tests_{i}")
            names.append(name)
            depth = 0; started = False; kk = i
            while kk < len(lines):
                b = balance(lines[kk])
                depth += b
                if b != 0: started = True
                if started and depth <= 0: break
                kk += 1
            body = []
            for l in lines[i:kk+1]:
                if l.startswith("#[cfg(test)]") or l.startswith(f"mod {name} {{"):
                    continue
                l2 = l.rstrip("\r\n") + "\n"
                st = l2.lstrip(" ")
                ind = len(l2) - len(st)
                body.append(" " * max(ind - 4, 0) + st)
            while body and body[-1].strip() == "": body.pop()
            if body and body[-1].strip() == "}": body.pop()
            dedented = []
            for l in body:
                l2 = l.rstrip("\r\n")
                st = l2.lstrip(" ")
                ind = len(l2) - len(st)
                dedented.append(" " * max(ind - 4, 0) + st)
            (OUT / f"{name}.rs").write_text("\n".join(dedented) + "\n", encoding="utf-8")
            i = kk + 1
            continue
        i += 1
    
    dyn = "\n".join(f"#[cfg(test)]\nmod {n};" for n in names)
    mt = mod_rs.read_text(encoding="utf-8").rstrip() + "\n\n" + dyn + "\n"
    mod_rs.write_text(mt, encoding="utf-8")
    
    src_path.unlink()
    
    for f in sorted(OUT.iterdir()):
        txt = f.read_text(encoding="utf-8")
        bal = 0
        for ln in txt.split("\n"):
            if ln.strip():
                bal += balance(ln)
        status = "OK" if bal == 0 else f"UNBALANCED({bal})"
        print(f"{txt.count(chr(10))+1:5d}  {f.name}  {status}")

if __name__ == "__main__":
    main()
