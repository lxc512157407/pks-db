# -*- coding: utf-8 -*-
"""B31 辅助：给所有 FieldDef {...} 结构字面量（无 ..Default::default() 的）
机械补 `auto_increment: false,`——多行感知（花括号配平），只在字面量闭合前插入。"""
import re, sys, io
from pathlib import Path

sys.stdout = io.TextIOWrapper(sys.stdout.buffer, encoding='utf-8')

ROOT = Path(__file__).parent.parent
total = 0
files_touched = 0

for rs in ROOT.rglob('*.rs'):
    try:
        s = rs.read_text(encoding='utf-8')
    except UnicodeDecodeError:
        continue  # 非 UTF-8（二进制/BOM 变体）不属源码面
    if 'FieldDef {' not in s or 'auto_increment' in s:
        continue
    out = []
    i = 0
    n = len(s)
    inserted = 0
    while i < n:
        m = re.compile(r'FieldDef\s*\{').search(s, i)
        if not m:
            out.append(s[i:])
            break
        start = m.end()  # 指向 '{' 后
        out.append(s[i:start])
        # 花括号配平扫描（跳过字符串/注释粗略：Rust 结构字面量极少含 { 字符串陷阱）
        depth = 1
        j = start
        while j < n and depth > 0:
            c = s[j]
            if c == '{':
                depth += 1
            elif c == '}':
                depth -= 1
            j += 1
        close = j - 1  # 匹配的 '}' 位置
        body = s[start:close]
        if 'Default::default()' not in body:
            # 插入：找 body 最后一个顶层字段的逗号后（简单：body 尾部空白前插）
            stripped = body.rstrip()
            if not stripped.endswith(','):
                # 单行字面量无尾逗号（如 FieldDef { name: "x".into(), .. } 少见）——跳过手工处理
                out.append(s[start:close + 1])
                i = close + 1
                continue
            indent_m = re.search(r'\n(\s*)\S', body)
            indent = indent_m.group(1) if indent_m else '            '
            out.append(stripped + f'\n{indent}auto_increment: false,\n' + body[len(stripped):] + '}')
            inserted += 1
        else:
            out.append(s[start:close + 1])
        i = close + 1
    if inserted:
        rs.write_text(''.join(out), encoding='utf-8')
        total += inserted
        files_touched += 1

print(f'B31 补字段：{total} 处 / {files_touched} 文件')
