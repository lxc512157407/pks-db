# -*- coding: utf-8 -*-
"""copy_engine 测试文件重新提取 v2：字符串/字符字面量感知的花括号配对。"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\scripts\_copy_orig.rs")
OUT = pathlib.Path(r"F:\datachain\pks-db\crates\pks-datafusion\src\copy_engine")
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
    s = strip_literals(line).strip()
    if s.startswith("//"):
        return 0
    return s.count("{") - s.count("}")


i = 0
count = 0
while i < len(lines):
    if lines[i].startswith("#[cfg(test)]"):
        j = i + 1
        while j < len(lines) and (lines[j].strip() == "" or lines[j].startswith("//")):
            j += 1
        m = re.match(r"^mod (\w+) \{$", lines[j])
        if not m:
            i += 1
            continue
        name = m.group(1)
        depth = 0
        started = False
        k = j
        while k < len(lines):
            b = balance(lines[k])
            depth += b
            if b != 0:
                started = True
            if started and depth <= 0:
                break
            k += 1
        body = []
        for l in lines[i : k + 1]:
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
        print("extracted", name, "span", i, "-", k, "=", k - i + 1, "lines")
        count += 1
        i = k + 1
        continue
    i += 1
print("total mods:", count)
