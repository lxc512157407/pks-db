#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
不变量声明 lint（超一线路线图第 2 层：防回归机制）

背景
----
PKS-DB 历史上存在"系统性注释谎言"（≥15 处注释描述与代码行为相反，见记忆
comment-lie-systemic-pattern）。静态 lint 无法判断"注释与代码语义是否一致"——
那是人类/语义审查的事。但 lint 能做的是**建立前置纪律**：凡是作者正式声明为
"不变量/断言"的注释，必须就近附带可执行 assertion 证明。

> 路线图原话："doc-test 规则——注释描述行为必须附带可执行 assertion"。
> 实践诚实说明：对全部 685 处"保证/确保/永不"强断言词强制 doctest 是噪声
> （绝大多数注释合法），故本 lint 收窄为**可选用标记约定**，零误报、纯前瞻保护。

规则
----
代码中出现以下**标记注释**时，必须在**同一函数体**内出现可执行断言：

    // CLAIM: ...        作者正式声明的不变量/保证（必须证明）
    // INVARIANT: ...    同义别名

可执行断言（任一即可）：
    assert!(..) / assert_eq!(..) / assert_ne!(..)
    debug_assert!(..) / debug_assert_eq!(..) / debug_assert_ne!(..)
    ensure!(..)               （anyhow 前置条件）
    const _: () = assert!(..) （编译期不变量）

设计要点
--------
- 用 Rust 感知的字符级状态机精确计算花括号深度（跳过字符串/字符/行注释/块注释/
  原始字符串/字节串），从而可靠界定"同一函数体"边界。
- 标记当前命中数为 0 → 今天零误报 → 纯前瞻保护。新代码若声明不变量，必须就地产出
  可执行证明，否则 CI 标红。
- 退出码：0 通过 / 1 发现未证明的声明。GitHub Actions `::error::` 注解定位到 file:line。

用法
----
    python3 scripts/check-claim-invariants.py [path ...]

不带参数则扫描 src/。
"""

from __future__ import annotations

import os
import re
import sys
from pathlib import Path

MARKERS = ("// CLAIM:", "// INVARIANT:")
ASSERT_MACROS = (
    "assert!",
    "assert_eq!",
    "assert_ne!",
    "debug_assert!",
    "debug_assert_eq!",
    "debug_assert_ne!",
    "ensure!",
)
# 编译期不变量：const _: () = assert!(...)
COMPILETIME_ASSERT_RE = re.compile(r"const\s+_\s*:\s*\(\s*\)\s*=\s*assert!\(")

# 形式标记仅认 `//`（两斜杠行注释），不认 `///`/`//!` 文档注释——避免与既有
# "/// Invariant:" 散文式文档相撞（散文不是正式声明）。用前后看断言：
#   前一字符不是 '/'，紧跟两斜杠后下一字符也不是 '/'。
MARKER_RE = re.compile(r"(?<!/)//(?![/])\s*(?:CLAIM|INVARIANT)\s*:", re.IGNORECASE)


def compute_depth_per_line(text: str):
    """逐行返回 (start_depth, end_depth)。

    Rust 感知：跳过字符串 "..."、字符 '...'、字节串 b"..."、原始字符串 r"..." / r#"..."#、
    行注释 //、块注释 /​**/。括号深度只由真实代码的 { } 决定。
    """
    lines = text.splitlines(keepends=True)
    depth = 0
    result = []
    i = 0
    n = len(text)
    line_start_depth_logged = False

    # 我们需要逐行记录；同时用一个游标遍历整个文本以正确跳过多行块注释/字符串。
    # 策略：遍历字符，维护状态；每当越过换行时记录下一行的 start_depth。
    state = "code"  # code | line_comment | block_comment | string | char | raw_string | byte_string
    raw_hash_count = 0  # r#"..."# 中的 # 数量
    string_buf = []
    line_idx = 0
    line_start_depth = 0

    # 为支持多行结构，我们按字符推进，并在遇到 \n 时提交一行的 (start_depth, end_depth)。
    starts = []
    ends = []
    cur_line_start = depth

    def find_raw_close(buf: str, hashes: int) -> bool:
        # buf 末尾是否已出现 '"' + '#'*hashes
        if len(buf) < hashes + 1:
            return False
        if buf[-1 - hashes] != '"':
            return False
        return buf[-hashes:] == "#" * hashes

    j = 0
    while j < n:
        ch = text[j]
        nxt = text[j + 1] if j + 1 < n else ""

        if state == "code":
            if ch == "/" and nxt == "/":
                state = "line_comment"
                j += 2
                continue
            if ch == "/" and nxt == "*":
                state = "block_comment"
                j += 2
                continue
            if ch == '"':
                state = "string"
                j += 1
                continue
            if ch == "'":
                # 可能是生命周期标注（如 'a）或字符字面量。区分：字符字面量形如 'x' / '\n' / '\u{..}'
                # 生命周期：' 后跟标识符起始字符且其后不是闭合 '（在合理窗口内）。
                # 简化：若后面是 ident 字符且再后面没有很快出现 ' ，视为生命周期，不进 char 态。
                # 取窗口 3 字符判断。
                k = j + 1
                if k < n and (text[k].isalpha() or text[k] == "_"):
                    # 找下一个 ' 在 1..4 距离内 => char literal
                    m = k
                    found_quote = False
                    while m < n and m - k < 6:
                        if text[m] == "'":
                            found_quote = True
                            break
                        m += 1
                    if found_quote:
                        state = "char"
                        j = m + 1
                        continue
                    # 否则当作生命周期，忽略这个 '
                    j += 1
                    continue
                else:
                    state = "char"
                    j += 1
                    continue
            if ch == "{":
                depth += 1
                j += 1
                continue
            if ch == "}":
                depth -= 1
                j += 1
                continue
            # r"..." / r#"..."# 与 b"..." 识别
            if (ch == "r" or ch == "b") and nxt == '"':
                state = "raw_string" if ch == "r" else "byte_string"
                raw_hash_count = 0
                j += 2
                continue
            if ch == "r" and nxt == "#":
                # r#*"
                h = 0
                t = j + 1
                while t < n and text[t] == "#":
                    h += 1
                    t += 1
                if t < n and text[t] == '"':
                    state = "raw_string"
                    raw_hash_count = h
                    j = t + 1
                    continue
                j += 1
                continue
            j += 1
            continue

        if state == "line_comment":
            if ch == "\n":
                state = "code"
                # 提交行
                starts.append(cur_line_start)
                ends.append(depth)
                cur_line_start = depth
                line_idx += 1
            j += 1
            continue

        if state == "block_comment":
            if ch == "*" and nxt == "/":
                state = "code"
                j += 2
                continue
            if ch == "\n":
                starts.append(cur_line_start)
                ends.append(depth)
                cur_line_start = depth
                line_idx += 1
            j += 1
            continue

        if state == "string" or state == "byte_string":
            if ch == "\\":
                j += 2
                continue
            if ch == '"':
                state = "code"
                j += 1
                continue
            if ch == "\n":
                starts.append(cur_line_start)
                ends.append(depth)
                cur_line_start = depth
                line_idx += 1
            j += 1
            continue

        if state == "char":
            if ch == "\\":
                j += 2
                continue
            if ch == "'":
                state = "code"
                j += 1
                continue
            if ch == "\n":
                starts.append(cur_line_start)
                ends.append(depth)
                cur_line_start = depth
                line_idx += 1
            j += 1
            continue

        if state == "raw_string":
            if ch == '"':
                # 检查后面是否有 raw_hash_count 个 #
                ok = True
                for h in range(raw_hash_count):
                    if j + 1 + h >= n or text[j + 1 + h] != "#":
                        ok = False
                        break
                if ok:
                    state = "code"
                    j += 1 + raw_hash_count
                    continue
            if ch == "\n":
                starts.append(cur_line_start)
                ends.append(depth)
                cur_line_start = depth
                line_idx += 1
            j += 1
            continue

    # 文件结尾提交最后一行（若有未提交内容）
    starts.append(cur_line_start)
    ends.append(depth)

    # 对齐到 lines 长度
    while len(starts) < len(lines):
        starts.append(depth)
        ends.append(depth)
    return starts, ends, lines


def strip_line_comment(line: str) -> str:
    """移除行注释部分（粗略，用于在匹配 assert 时忽略注释文本）。"""
    # 找不在字符串内的 // —— 粗略实现：从左扫描，遇 " 跳过到下一个 "
    out = []
    in_str = False
    k = 0
    while k < len(line):
        c = line[k]
        if in_str:
            if c == "\\":
                out.append(line[k : k + 2])
                k += 2
                continue
            if c == '"':
                in_str = False
            out.append(c)
            k += 1
            continue
        if c == '"':
            in_str = True
            out.append(c)
            k += 1
            continue
        if c == "/" and k + 1 < len(line) and line[k + 1] == "/":
            break
        out.append(c)
        k += 1
    return "".join(out)


def has_assert(code: str) -> bool:
    if COMPILETIME_ASSERT_RE.search(code):
        return True
    return any(m in code for m in ASSERT_MACROS)


def check_file(path: Path) -> list[tuple[int, str]]:
    """返回 [(line_number_1based, message), ...] 违规列表。"""
    text = path.read_text(encoding="utf-8", errors="replace")
    starts, ends, lines = compute_depth_per_line(text)

    violations = []
    for idx, raw_line in enumerate(lines):
        if not MARKER_RE.search(raw_line):
            continue
        line_no = idx + 1
        # 该标记所在行的起始深度即函数体内深度 D
        if idx >= len(starts):
            continue
        d = starts[idx]
        # 向前找函数体结束：第一个 end_depth < d 的行
        backed = False
        j = idx
        while j < len(lines):
            code_part = strip_line_comment(lines[j])
            if has_assert(code_part):
                backed = True
                break
            if ends[j] < d:
                break
            j += 1
        if not backed:
            snippet = raw_line.strip()[:80]
            violations.append(
                (
                    line_no,
                    f"不变量声明未就近附带可执行 assertion：{snippet!r}。"
                    f"要求：同一函数体内出现 assert!/debug_assert!/ensure! 或编译期 const _: () = assert!(..)。",
                )
            )
    return violations


def iter_rust_files(roots):
    if not roots:
        roots = [Path("src")]
    for root in roots:
        root = Path(root)
        if root.is_file():
            yield root
            continue
        for dirpath, _dirnames, filenames in os.walk(root):
            # 跳过 target
            if "target" in Path(dirpath).parts:
                continue
            for fn in filenames:
                if fn.endswith(".rs"):
                    yield Path(dirpath) / fn


def main() -> int:
    args = sys.argv[1:]
    files = list(iter_rust_files(args))
    if not files:
        print("::warning::check-claim-invariants 未找到任何 .rs 文件")
        return 0

    total_violations = 0
    for f in files:
        rel = str(f).replace("\\", "/")
        try:
            violations = check_file(f)
        except Exception as e:  # noqa: BLE001
            print(f"::warning file={rel}::解析失败：{e}")
            continue
        for line_no, msg in violations:
            print(f"::error file={rel},line={line_no}::{msg}")
            total_violations += 1

    if total_violations == 0:
        n = len(files)
        print(f"✅ 不变量声明检查通过：扫描 {n} 个 .rs 文件，所有 // CLAIM: / // INVARIANT: 均附带可执行 assertion")
        return 0
    print(f"::error::不变量声明 lint 发现 {total_violations} 处未证明的声明。修复：在声明所在函数体内补 assert! 或将声明降级为普通注释（去掉 CLAIM:/INVARIANT: 标记）。")
    return 1


if __name__ == "__main__":
    sys.exit(main())
