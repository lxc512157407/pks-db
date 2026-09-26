# -*- coding: utf-8 -*-
"""通用测试外移工具：把 <file>.rs 的内嵌 #[cfg(test)] mod 提取到 <file>/ 目录模块。

用法：py scripts/extract_tests_generic.py <path.rs> [path2.rs ...]
- 单测试 mod：file.rs → file/mod.rs（核心） + file/<modname>.rs
- 无测试 mod 的 #[cfg(test)] 顶层项：整体作为 file/tests.rs
- 父模块声明不变（file.rs → file/mod.rs 模块路径不变）
"""
import pathlib, re, sys


def strip_mod_block(name, ls, i):
    """ls 从 #[cfg(test)] 行开始（下标 i），返回 (剥壳内容, 结束下标)。"""
    depth = 0
    started = False
    k = i
    while k < len(ls):
        if ls[k].strip().startswith("//") and "{" not in ls[k] and "}" not in ls[k]:
            k += 1
            continue
        depth += ls[k].count("{") - ls[k].count("}")
        if "{" in ls[k]:
            started = True
        if started and depth <= 0:
            break
        k += 1
    idx = next(x for x, l in enumerate(ls[i : k + 1], start=i) if l.startswith("mod %s {" % name) or l.startswith("pub mod %s {" % name))
    body = []
    for l in ls[idx + 1 : k]:
        l = l.rstrip("\r\n") + "\n"
        stripped = l.lstrip(" ")
        indent = len(l) - len(stripped)
        body.append(" " * max(indent - 4, 0) + stripped)
    while body and body[-1].strip() == "":
        body.pop()
    if body and body[-1].strip() == "}":
        body.pop()
    return "".join(body), k


def process(path):
    src = pathlib.Path(path)
    text = src.read_text(encoding="utf-8")
    ls = text.split("\n")
    # 找全部 #[cfg(test)] mod
    mods = []
    i = 0
    while i < len(ls):
        if ls[i].startswith("#[cfg(test)]") or ls[i].startswith("#[cfg(all(test"):
            j = i + 1
            while j < len(ls) and (ls[j].strip() == "" or ls[j].startswith("//")):
                j += 1
            m = re.match(r"^(?:pub )?mod (\w+) \{$", ls[j])
            if m:
                body, k = strip_mod_block(m.group(1), ls, i)
                mods.append((m.group(1), i, k, body))
                i = k + 1
                continue
        i += 1
    if not mods:
        print("skip（无内嵌测试 mod）:", src)
        return
    out_dir = src.parent / src.stem
    out_dir.mkdir(exist_ok=True)
    # 核心 = 删除测试区间后的文本
    drop = set()
    for _, a, b, _ in mods:
        drop.update(range(a, b + 1))
    core_lines = [l for idx, l in enumerate(ls) if idx not in drop]
    core = "\n".join(core_lines)
    # mod.rs：核心 + 声明
    decls = "\n".join("#[cfg(test)]\nmod %s;" % n for n, _, _, _ in mods)
    if not core.endswith("\n"):
        core += "\n"
    core += "\n" + decls + "\n"
    (out_dir / "mod.rs").write_text(core, encoding="utf-8")
    for name, _, _, body in mods:
        (out_dir / ("%s.rs" % name)).write_text(body, encoding="utf-8")
    src.unlink()
    print("done:", src.stem, "->", len(mods), "test file(s); core", len(core_lines), "lines")


for arg in sys.argv[1:]:
    process(arg)
