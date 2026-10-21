#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""PKS 自研语料格式 lint（spec docs/PKS_SLT_CORPUS_SPEC.md v3.5 可机械判定项）。

用途：sweep 绿 ≠ 格式合规（行为断言抓不到记录头形态问题——裸 `query rowsort`
曾 51/51 静默落空排序）。本脚本补格式层：

  ERROR（exit 1）：
    E1  query 类型串含 T/I/R 以外字符（spec §1.2）；裸 `query rowsort`
        （"rowsort" 被上游 parser 消费为类型串，排序落空，spec §4.4）
    E2  statement ok 下跑 SELECT（上游硬报 StatementHasResults，spec §1.1）
    E3  statement count N 断言 DML 影响行数（adapter 恒返 0，spec §1.1）
    E4  statement error 用 SQLSTATE 形态（adapter 不返回，spec §1.1）
    E5  ER_ 错误码形态（不支持，spec §1.1/§6）
    E6  onlyif/skipif（单引擎不需要，spec §1.5）
    E7  require（= 文件级无条件跳过，spec §2.4）
    E8  外部元层语法 :var / :' / :" / \\set（spec §2.8/§6）
    E9  顶层文件出现扩展指令 loop/foreach/endloop/include/set variable
        （轻量门不过 slt_ext，整文件 parse 失败，spec §2）
  WARN（不阻断，人工复核）：
    W1  多行期望无 rowsort（行序敏感，spec §1.3）
    W2  标签数 ≠ SELECT 投影列数（人读误导，spec §1.2）
    W3  期望值出现 true/false（应写 1/0，spec §1.4）或小写 null（应 NULL）

用法：
    py scripts/check_slt_corpus_format.py [corpus/pks-native]     # 默认全量
    py scripts/check_slt_corpus_format.py corpus/pks-native/variant/pairs_v1.slt

退出码：有 ERROR 非 0；仅 WARN 为 0。检查器只筛不判，裁决人工（AGENTS 纪律）。
"""
import re
import sys
from pathlib import Path

SORT_MODES = {"rowsort", "valuesort", "nosort"}
VALID_TYPES = set("TIR")
EXT_DIRECTIVES = ("loop", "foreach", "endloop", "include", "set variable")
DML_KEYWORDS = ("UPDATE", "DELETE", "INSERT", "REPLACE", "MERGE", "UPSERT")

# E8（spec §2.8/§6）：外部元层语法 `:var` / `:'var'` / `:"var"` / `\set`。
# 旧式 `:\"?\w+` 会在**单引号字面量内部**误报（JSON 成员 `{"a":1}` 的 `:1`、
# 时间字面量 `'13:45:00'` 的 `:45`），也会把 `::type` cast 的第二冒号当变量
# （`::jsonb` → `:jsonb`）——pks-native 首次出现 cast/JSON 字面量即 16 条 FP
# （plan66 S2 R8-R10 首跑实锤）。先剥单引号字面量，再要求 `:` 不在词字符/
# 冒号之后（排除 `::` 与 `a:b`）。psql 元层 `:'var'` 的引号**紧跟冒号**——
# 这类不剥（lookbehind `(?<!:)`），否则变量名被当字面量吞掉、真阳性漏报。
_SQL_STRING_LITERAL = re.compile(r"(?<!:)'((?:[^']|'')*)'")
_PSQL_META = re.compile(
    r"(?<![:\w])(?::(?:'[A-Za-z_]\w*'|\"[A-Za-z_]\w*\"|[A-Za-z_]\w*)|\\set\b|\\getenv\b)"
)


def strip_sql_string_literals(s: str) -> str:
    """剥去单引号字面量（含 '' 转义；`:'var'` 的引号不剥），供 E8 扫描。"""
    return _SQL_STRING_LITERAL.sub("''", s)



class Lint:
    def __init__(self, path: Path):
        self.path = path
        self.errors = 0
        self.warns = 0
        self.reports = []

    def err(self, line_no, code, msg):
        self.errors += 1
        self.reports.append(f"ERROR {code} {self.path}:{line_no}: {msg}")

    def warn(self, line_no, code, msg):
        self.warns += 1
        self.reports.append(f"WARN  {code} {self.path}:{line_no}: {msg}")

    def run(self, is_top_level: bool):
        text = self.path.read_text(encoding="utf-8", errors="replace")
        lines = text.split("\n")
        # 顶层文件必须纯标准 SLT：扩展指令一律 ERROR（E9）
        for i, ln in enumerate(lines, 1):
            stripped = ln.strip()
            low = stripped.lower()
            if not stripped or stripped.startswith("#"):
                continue
            first = low.split(" ", 1)[0]
            if is_top_level and any(low.startswith(d) for d in EXT_DIRECTIVES):
                self.err(i, "E9", f"顶层文件禁扩展指令（轻量门不过 slt_ext）: {stripped[:60]}")
            if first in ("onlyif", "skipif"):
                self.err(i, "E6", f"单引擎语料不需要条件指令: {stripped[:60]}")
            if first == "require":
                self.err(i, "E7", "require = 文件级无条件跳过，禁用（spec §2.4）")
            if re.search(r"error \(\d{5}\)", low):
                self.err(i, "E4", "SQLSTATE 形态不可用（adapter 不返回，spec §1.1）")
            if "ER_" in stripped and first in ("statement", "query"):
                self.err(i, "E5", "ER_XXX 错误码形态不支持（spec §1.1）")
            if _PSQL_META.search(strip_sql_string_literals(stripped)):
                self.err(i, "E8", f"外部元层语法不进 pks-native（spec §6）: {stripped[:60]}")
        # query / statement 记录级检查
        self._scan_records(lines)
        return self.errors, self.warns, self.reports

    def _scan_records(self, lines):
        i = 0
        n = len(lines)
        while i < n:
            ln = lines[i]
            stripped = ln.strip()
            if stripped.startswith("query ") or stripped == "query":
                i = self._check_query(lines, i)
            elif stripped.startswith("statement"):
                i = self._check_statement(lines, i)
            else:
                i += 1

    def _record_sql(self, lines, start):
        """收集记录 SQL 行（到 ---- / 空行 / 下一条指令为止），返回 (sql_lines, next_i, sep_i)。"""
        sql = []
        i = start + 1
        n = len(lines)
        while i < n:
            s = lines[i].strip()
            if not s or s.startswith("#") or s.startswith(("statement", "query", "halt", "hash-threshold")):
                break
            if s == "----":
                return sql, i, i  # separator found
            sql.append(s)
            i += 1
        return sql, i, None

    def _check_query(self, lines, start):
        head = lines[start].strip()
        tokens = head.split()[1:]
        type_str, sort_mode = None, None
        if tokens:
            if tokens[0] in SORT_MODES:
                # 裸 `query rowsort`：无类型串，"rowsort" 被当类型串消费
                self.err(start + 1, "E1", f"query 记录缺类型串（'{tokens[0]}' 被上游消费为类型标签，排序落空，spec §4.4）")
                sort_mode = tokens[0]
                type_str = ""
            else:
                type_str = tokens[0]
                sort_mode = tokens[1] if len(tokens) > 1 else None
                bad = sorted(set(type_str) - VALID_TYPES)
                if bad:
                    self.err(start + 1, "E1", f"类型串含无效字符 {bad}（只认 T/I/R，spec §1.2）")
        else:
            self.err(start + 1, "E1", "query 记录缺类型串（spec §1.2）")
            type_str = ""
        sql, next_i, sep_i = self._record_sql(lines, start)
        # 期望行
        expected = []
        if sep_i is not None:
            j = sep_i + 1
            while j < len(lines):
                s = lines[j].strip()
                if not s or s.startswith("#") or s.startswith(("statement", "query", "halt", "hash-threshold")):
                    break
                expected.append((j + 1, s))
                j += 1
            next_i = j
        # W1 多行无 rowsort
        if len(expected) > 1 and sort_mode != "rowsort":
            self.warn(start + 1, "W1", f"多行期望（{len(expected)} 行）未用 rowsort（行序敏感，spec §1.3）")
        # W3 渲染词表
        for row_no, s in expected:
            vals = s.split(" ")
            if any(v in ("true", "false") for v in vals):
                self.warn(row_no, "W3", "期望值 true/false 应写 1/0（spec §1.4）")
            if any(v == "null" for v in vals):
                self.warn(row_no, "W3", "期望值 null 应大写 NULL（spec §1.4）")
        # W2 标签数 vs 投影列数（启发式，只 warn）
        if type_str and sql:
            cols = self._project_cols(" ".join(sql))
            if cols is not None and cols != len(type_str):
                self.warn(start + 1, "W2", f"标签数 {len(type_str)} ≠ 投影列数 {cols}（spec §1.2）")
        return next_i

    def _check_statement(self, lines, start):
        head = lines[start].strip()
        sql, next_i, _ = self._record_sql(lines, start)
        joined = " ".join(sql)
        first_kw = joined.split(" ", 1)[0].upper() if joined else ""
        if re.match(r"statement\s+ok\b", head) and first_kw == "SELECT":
            self.err(start + 1, "E2", "statement ok 下跑 SELECT（上游报 StatementHasResults，spec §1.1）")
        if re.match(r"statement\s+count\b", head) and first_kw in DML_KEYWORDS:
            self.err(start + 1, "E3", "statement count 不能断言 DML 影响行数（adapter 恒返 0，spec §1.1）")
        return next_i

    @staticmethod
    def _project_cols(sql: str):
        """数 SELECT 投影列数（顶层逗号数+1）；解析不了返回 None。"""
        m = re.match(r"(?is)^\s*SELECT\s+(DISTINCT\s+)?(.+?)\s+FROM\s", sql)
        if not m:
            return None
        proj = m.group(2)
        depth, commas = 0, 0
        for ch in proj:
            if ch == "(":
                depth += 1
            elif ch == ")":
                depth -= 1
            elif ch == "," and depth == 0:
                commas += 1
        if depth != 0:
            return None
        return commas + 1


def main():
    args = sys.argv[1:]
    root = Path(args[0]) if args else Path("corpus/pks-native")
    if root.is_file():
        files = [root]
        base = root.parent.parent
    else:
        files = sorted(root.rglob("*.slt"))
        base = root
    total_err = total_warn = 0
    for f in files:
        is_top = f.parent == base
        lint = Lint(f)
        e, w, reports = lint.run(is_top)
        total_err += e
        total_warn += w
        for r in reports:
            print(r)
    print(f"\n== 语料格式 lint：{len(files)} 文件 | ERROR {total_err} | WARN {total_warn} ==")
    if total_err:
        print("结论：FAIL（spec 可机械判定项被违反，先修源文件再入库）")
        sys.exit(1)
    print("结论：PASS（WARN 项人工复核即可）")


if __name__ == "__main__":
    main()
