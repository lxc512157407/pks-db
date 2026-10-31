#!/usr/bin/env python3
"""PG regress → SLT 格式转换器 v2（plan41 W1-2d：PG regress 语料搬运）。

PG regress 格式：sql/（纯 SQL 脚本）+ expected/（psql 回显：语句回显后跟
结果行或 ERROR: 行）。SLT 格式：statement/query 记录 + 期望块。

v2 转换策略（对照 expected/*.out 做保真转换）：
- expected 中语句回显后首行 `ERROR:` → `statement error`（int2.sql 的
  '34.5'/'asdf' 等坏值用例，v1 全转 ok 是错的）
- SELECT 语句 → `query` 记录 + psql 对齐格式结果解析（| 分列、去表头、
  去 "(N rows)" 页脚、空行终止）——解析不干净的块保守降级 `statement ok`
- 其余语句（DDL/DML）→ `statement ok`
- PG 专有语法（函数/操作符/事务块/SET 会话等）按 SKIP_LINE 跳过

保真边界（如实记录，不装完美）：
- 语句与 expected 的配对用"规范化文本首现匹配"——同一文件重复语句只配首次
- 多行值/续行结果块解析不稳 → 降级 statement ok（SELECT 结果丢弃不硬凑）
- v1 的 mismatch 面仍由 SQLite 语料承担；PG 语料主价值 = 方言语句流 + error 面

用法：python scripts/pg_regress_to_slt.py [src_dir] [dst_dir]
默认：corpus/pg-regress → corpus/pg-regress-slt
"""

import re
import sys
from pathlib import Path

# 需要整段跳过的文件（PG 专有面，转了也是全 error 噪音）
SKIP_FILES = {
    "advisory_lock.sql", "async.sql", "copyselect.sql", "prepare.sql",
    "portals.sql", "cursor.sql", "plpgsql.sql", "constraints.sql",
    "domain.sql", "typed_table.sql", "with_clause.sql", "xmlmap.sql",
    "collate.icu.utf8.sql", "collate.linux.utf8.sql",
}

SKIP_LINE = re.compile(
    r"^\s*(?:"
    r"SET\s+(?:session_authorization|search_path|client_min_messages|"
    r"standard_conforming_strings|lock_timeout|statement_timeout|"
    r"client_encoding|datestyle|intervalstyle|"
    r"default_transaction_isolation|seed)\b"
    r"|CREATE\s+(?:FUNCTION|PROCEDURE|AGGREGATE|OPERATOR|TYPE|DOMAIN|"
    r"LANGUAGE|EXTENSION|PUBLICATION|SUBSCRIPTION|RULE|CAST|COLLATION)\b"
    r"|DROP\s+(?:FUNCTION|PROCEDURE|AGGREGATE|OPERATOR|TYPE|DOMAIN|"
    r"LANGUAGE|EXTENSION|PUBLICATION|SUBSCRIPTION|RULE|CAST|COLLATION)\b"
    r"|DO\s+\$"
    r"|COMMENT\s+ON\b"
    r"|GRANT\b|REVOKE\b"
    r"|ALTER\s+(?:SYSTEM|ROLE|USER|DEFAULT)\b"
    r"|VACUUM\b|ANALYZE\b|REINDEX\b|CLUSTER\b"
    r"|DISCARD\b|LISTEN\b|NOTIFY\b|UNLISTEN\b|LOAD\b"
    r"|CHECKPOINT\b|REASSIGN\b"
    r"|BEGIN\s*;|COMMIT;|ROLLBACK;|START TRANSACTION|END;"
    r"|SHOW\s+"
    r"|PREPARE\s+\w+\s+AS\b|EXECUTE\s+\w+|DEALLOCATE\s+\w+"
    r"|SELECT\s+check_estimated_rows\s*\("
    r"|SELECT\s+pg_input_is_valid\s*\("
    r"|SELECT\s+pg_input_error_info\s*\("
    r"|SELECT\s+\*?\s*FROM\s+check_estimated_rows\s*\("
    r"|CREATE\s+TEMP\s+TABLE\s+\w+\s+AS\s+SELECT\s+\*?\s*FROM\s+check_estimated_rows\b"
    r")",
    re.IGNORECASE,
)

# 复合类型定义例外（plan65 S6）：`CREATE TYPE n AS (field type, ...)` 保留为
# 语句——record 族函数（json_populate_record 等）的字段表来源，CREATE TYPE
# 定义丢弃后 `SELECT ia FROM json_populate_record(NULL::jsrec, …)` 无从建列。
# 其余 CREATE TYPE（RANGE / base / shell）仍整段跳过。
COMPOSITE_TYPE_START = re.compile(
    r"^CREATE\s+TYPE\s+\S+\s+AS\s*\(", re.IGNORECASE
)

# 域定义例外（plan65 S22）：`CREATE DOMAIN n AS base [constraints]` 保留为
# 语句——引擎侧 CREATE DOMAIN 已落账（router/domains.rs 注册表 + 基型镜像），
# record 族列值渲染按域名反查基型（js_int_array_1d → int4[]、
# j_ordered_pair → 复合）。丢弃后列型无从编型，populate 列退 jsonb 原文
# （json.slt ia1d/ia2d 族 + ordered_pair 8 条实锚）。CHECK 的
# `array_length(VALUE, n)` 形态路由器当普通约束登记，不阻断建域。
DOMAIN_START = re.compile(
    r"^CREATE\s+DOMAIN\s+", re.IGNORECASE
)
# DROP DOMAIN 与 CREATE 同白名单（json/jsonb 尾部有配对 drop——共享 catalog
# 模式下建/删对称，残留域会污染同 sweep 后续文件的语句账）。
DROP_DOMAIN_START = re.compile(
    r"^DROP\s+DOMAIN\s+(?:IF\s+EXISTS\s+)?\S+", re.IGNORECASE
)

# 文件级跳过（BATCH-43）：CREATE FUNCTION 残体文件——psql 源里函数体经
# dollar-quote/semicolon 破碎后，转换产物含 RETURNS/AS 悬空 token 的
# ParserError 源头（73+56 条）。语料值=函数测试，DF 无函数对象，整文件弃。
_SKIP_FUNC_FILES = {
    "create_function_3.sql",  # pg_compat 侧无函数面
}

ROWCOUNT_RE = re.compile(r"^\(\d+ rows?\)$")# 结果行合法性：| 分列的值或纯文本值；排掉表头分隔线/续行缩进等
RESULT_LINE_RE = re.compile(r"^\S.*$")


def norm(s: str) -> str:
    """规范化语句文本（空白折叠）用于 expected 内查找。"""
    return re.sub(r"\s+", " ", s).strip().rstrip(";")


def _last_top_semicolon(s: str) -> int:
    """最后一个顶层分号的下标（引号内分号与 `--` 行注释忽略）。

    原实现 `stripped.endswith(";")` 对 `SELECT …;  -- OK` 判假——连续多条
    带行注释的语句被合并成一个 statement 块，块内任一语句出错即整块记 err
    （plan65 S6b 实测：json.slt:4 一个块吞十余条 SELECT）。这里做最小
    词法扫描：单引号（'' 转义）与 `$tag$` 字符串内的分号忽略。
    多行 dollar 字符串（函数体）所在文件在 SKIP_FILES 内，不受影响。
    """
    i, n = 0, len(s)
    in_str = False
    in_dollar = None
    last = -1
    while i < n:
        c = s[i]
        if in_dollar is not None:
            if s.startswith(in_dollar, i):
                i += len(in_dollar)
                in_dollar = None
            else:
                i += 1
            continue
        if in_str:
            if c == "'":
                if i + 1 < n and s[i + 1] == "'":
                    i += 2
                    continue
                in_str = False
            i += 1
            continue
        if c == "'":
            in_str = True
            i += 1
            continue
        if c == "$":
            m = re.match(r"\$[A-Za-z_0-9]*\$", s[i:])
            if m:
                in_dollar = m.group(0)
                i += len(in_dollar)
                continue
        if c == "-" and i + 1 < n and s[i + 1] == "-":
            # 行注释：跳到行尾（多行语句中段注释不终止扫描）
            nl = s.find("\n", i)
            if nl < 0:
                break
            i = nl + 1
            continue
        if c == ";":
            last = i
        i += 1
    return last


def _ends_semicolon(s: str) -> bool:
    """语句是否以顶层分号结束（分号后允许同行注释，见 `_last_top_semicolon`）。"""
    idx = _last_top_semicolon(s)
    if idx < 0:
        return False
    tail = s[idx + 1 :].strip()
    return tail == "" or tail.startswith("--")


# plan71 ㉙：CREATE PROCEDURE 白名单（体形态窄化保留，见 convert_file 内注）
_PROC_CREATE_START = re.compile(
    r"^\s*CREATE\s+(?:OR\s+REPLACE\s+)?PROCEDURE\b", re.IGNORECASE
)
_PROC_BODY_KEEP = re.compile(
    r"\$\w*\$[\s\S]*?\$\w*\$|BEGIN\s+ATOMIC\b", re.IGNORECASE
)
_PROC_BODY_DROP = re.compile(
    # plpgsql 体（引擎无 plpgsql 语句执行面）与空体（剥壳后 `AS ;` 必炸）
    r"LANGUAGE\s+PLPGSQL\b|\$\w*\$\s*\$\w*\$",
    re.IGNORECASE,
)
# BEGIN ATOMIC 未配对（贪婪末次配对：末个 BEGIN ATOMIC 之后无 END 才算开）
_ATOMIC_OPEN = re.compile(
    r"BEGIN\s+ATOMIC\b(?!(?:(?!\bEND\b)[\s\S])*\bEND\b)", re.IGNORECASE
)


def _dollar_open(text: str) -> bool:
    """buffer 是否处于**未闭合**的 $tag$ 串内（跨行判定，plan71 ㉙）。

    单行 `_ends_semicolon` 无法感知前几行开的 dollar 壳——`AS $$` 后的
    `INSERT …;`（体内分号）会被误判语句结束，CREATE PROCEDURE 体拦腰
    切断。扫全 buffer：遇 $tag$ 开壳记录 tag，遇**同 tag** 闭合复位；
    行注释/单引号串内的 $ 不算（与 _last_top_semicolon 同款状态机）。
    """
    i, n = 0, len(text)
    in_str = False
    in_line_comment = False
    in_dollar = None
    while i < n:
        c = text[i]
        if in_line_comment:
            if c == "\n":
                in_line_comment = False
            i += 1
            continue
        if in_dollar is not None:
            if text.startswith(in_dollar, i):
                i += len(in_dollar)
                in_dollar = None
            else:
                i += 1
            continue
        if in_str:
            if c == "'":
                if i + 1 < n and text[i + 1] == "'":
                    i += 2
                    continue
                in_str = False
            i += 1
            continue
        if c == "'":
            in_str = True
            i += 1
            continue
        if c == "-" and i + 1 < n and text[i + 1] == "-":
            in_line_comment = True
            i += 2
            continue
        if c == "$":
            m = re.match(r"\$[A-Za-z_0-9]*\$", text[i:])
            if m:
                in_dollar = m.group(0)
                i += len(in_dollar)
                continue
        i += 1
    return in_dollar is not None


def parse_expected(out_path: Path) -> dict[str, tuple[bool, list[str] | None]]:
    """解析 expected/*.out：返回 {规范化语句: (期望 error, 结果行 or None)}。

    psql 回显格式：语句行（可能多行）后跟
      - `ERROR:  ...`（错误期望）
      - 或表头 + ---- 分隔线 + 数据行（可能空）+ 可选 (N rows) 页脚
    单列结果无 | 分隔；多列用 " | " 分隔。
    解析不干净的结果块标 None（调用方降级）。
    """
    text = out_path.read_text(encoding="utf-8", errors="replace")
    lines = text.splitlines()
    mapping: dict[str, tuple[bool, list[str] | None]] = {}
    # 重复语句文本登记（plan64 日期批 2026-10-20 实锤修复）：同文本语句在
    # expected 里出现多次（date.slt 三段 `SELECT date '01/02/03'` 跨
    # datestyle 段各自期望不同）——dict 覆盖语义会让后段值覆盖前段，转换
    # 出的 SLT 期望与 PG 原始 expected 矛盾（v 实测三段全拍平成 dmy 值）。
    # 修法：首次出现登记期望；重复出现把 key 标记为"不可校验"（None），
    # convert 侧降级 statement ok（诚实不校验优于错值校验）。
    seen_dup: set[str] = set()
    conflict_dropped: set[str] = set()
    # 重复出现语句的后续期望值收集（plan64 日期批二修：值全同保留可校验）
    dup_values: dict[str, list[tuple[bool, list[str] | None]]] = {}
    i = 0
    n = len(lines)
    while i < n:
        line = lines[i]
        # 语句回显检测：非空、不以 ERROR/WARNING/LINE/NOTE/CONTEXT/HINT/白空格开头
        # （HINT 前缀漏拦的实证：date.out:107 的 HINT 行被当语句开头吞掉下一行
        # 真语句——首个 `SELECT date '01/02/03'` 并进 HINT key，ymd 段期望
        # 被挂错键，干净的 dmy 段键值上位=拍平根因，plan64 日期批实锤）
        if (
            line
            and not line.startswith(
                (
                    "ERROR:",
                    "WARNING:",
                    "NOTICE:",
                    "INFO:",
                    "LOG:",
                    "DEBUG:",
                    "DETAIL:",
                    "HINT:",
                    "CONTEXT:",
                    "STATEMENT:",
                    "QUERY:",
                    "LOCATION:",
                    "PL/pgSQL",
                    "LINE ",
                    " ",
                    "\t",
                )
            )
            and not ROWCOUNT_RE.match(line.strip())
            # psql 元命令（`\pset null NULL` / `\set` / `\echo`）不是 SQL 语句
            # ——它们曾在 jsonb.out 里吞掉 37k 字符（含整个下标章节），
            # 使后续语句全部失去 expected 映射（plan65 S7b 实测）。
            and not line.startswith("\\")
            and not line.startswith("--")
        ):
            # 收集完整语句回显（到分号结尾）
            # 行中注释防护（plan64 日期批三修）：`SET ...;  -- comment` 的
            # 行尾注释让 rstrip().endswith(";") 恒 False——回显吞行跨过
            # 真语句边界，把下一语句并进 SET 键（date.out:73 实锤吞掉
            # 首个 `SELECT date 'January 8, 1999'`）。剥行尾注释后再判。
            def _ends_stmt(s: str) -> bool:
                code = s
                # 简易剥注释：只处理无引号内 "--" 的常见形态（语句回显行
                # 出现引号内 -- 的概率为零——psql 回显的是已提交 SQL 文本，
                # 引号内 -- 属于字符串常量，语句本身仍以 ; 结尾在注释前）
                if "--" in code:
                    # 引号感知：引号外的 -- 才是注释
                    in_q = False
                    for pos, ch in enumerate(code):
                        if ch == "'":
                            in_q = not in_q
                        elif ch == "-" and not in_q and code[pos:pos + 2] == "--":
                            code = code[:pos]
                            break
                return code.rstrip().endswith(";")
            echo_lines = [line]
            stmt_text = line
            while not _ends_stmt(stmt_text) and i + 1 < n:
                i += 1
                echo_lines.append(lines[i])
                stmt_text += "\n" + lines[i]
            key = norm(stmt_text)
            i += 1
            # 重复出现检测：首次登记不覆盖；重复出现把该次期望收进
            # dup_values（终段按"值是否互相矛盾"决定降级与否）
            is_dup = bool(key) and key in mapping
            if is_dup:
                seen_dup.add(key)
            # 期望块首行
            if i < n and lines[i].startswith("ERROR:"):
                if is_dup:
                    dup_values.setdefault(key, []).append((True, None))
                else:
                    mapping[key] = (True, None)
            elif i < n and _ends_stmt(lines[i]):
                # 下一行已是新语句回显（分号结尾）：本语句无期望块
                # （INSERT/SET/UPDATE 等无 psql 输出）——不登记，让 convert
                # 按无期望处理（statement ok）。此前会把下条语句吞成空 rows
                # 登记 (False, [])→错转 query 校验空结果（plan64 日期批四修）。
                pass
            else:
                # 结果块：表头行（可无）+ 分隔线（---+---）+ 数据行
                rows: list[str] = []
                clean = True
                j = i
                # psql 对齐格式：表头行 + 分隔线（全 -+| 构成）+ 数据行。
                # 判据 = 分隔线本身；其正上方一行（若存在）为表头，一并吞掉。
                if j < n and lines[j].strip() and set(lines[j].strip()) <= set("-+|"):
                    # 当前行是分隔线：表头在它上面（i 指向语句后首行=表头）
                    j += 1  # 跳过表头（i）与分隔线（j）
                elif (
                    j + 1 < n
                    and lines[j + 1].strip()
                    and set(lines[j + 1].strip()) <= set("-+|")
                    and lines[j].strip()
                    and not lines[j].startswith("ERROR:")
                ):
                    j += 2  # 跳过表头（j）与分隔线（j+1）
                while j < n:
                    l = lines[j]
                    if not l.strip():
                        # 空行：psql 对齐格式下，单列空值/NULL 渲染为整行空白。
                        # sqllogictest 0.29 parser（parser.rs:1143 parse_multiple_result）
                        # 把「单行空白」当作空值数据行、「双行空白」才是结果块终止。
                        # 原 `break` 会把空值行及其后同结果块的数据行整段丢弃
                        # （plan65 S22 复盘：json 家族 354 条语句期望结果被截断，
                        # 净丢失 ~433 行）。修正：向前看下一个非空行判定——
                        #  - 紧跟下条语句回显（分号结尾）或 ERROR: → 真终止（结果块与
                        #    下条语句之间的间隔空行），break 不追加；
                        #  - 否则（紧跟数据行或 (N rows) 页脚）→ 空行是单列空值数据行，
                        #    保留为空值行继续解析，不再丢弃其后数据行。
                        k = j + 1
                        while k < n and not lines[k].strip():
                            k += 1
                        if k >= n:
                            break
                        nxt = lines[k]
                        if nxt.startswith("ERROR:") or nxt.rstrip().endswith(";"):
                            break
                        rows.append("")  # 单列空值数据行（空字符串）
                        j = k
                        continue
                    if ROWCOUNT_RE.match(l.strip()):
                        j += 1
                        continue
                    if l.startswith("ERROR:"):
                        clean = False
                        break
                    # 下一语句回显终止（plan64 日期批四修）：无期望块的语句
                    # （SET 等无 psql 输出）之后，紧随的下一条语句回显行会被
                    # `^\S.*$` 当数据行吞掉（RESULT_LINE_RE 匹配一切非空白
                    # 行——date.out:74 'SET datestyle TO ymd;' 吞掉 75 行
                    # `SELECT date 'January 8, 1999'` 实锤）。语句回显特征 =
                    # 以分号结尾的行（数据行从不带分号）。
                    if l.rstrip().endswith(";"):
                        break
                    # 数据行：允许 | 分列或整行单值；不允许制表对齐续行
                    vals = [v.strip() for v in l.split("|")] if "|" in l else [l.strip()]
                    if all(RESULT_LINE_RE.match(v) or v == "" for v in vals):
                        rows.append("\t".join(vals))
                    else:
                        clean = False
                    j += 1
                if key and key not in mapping:
                    mapping[key] = (False, rows if clean else None)
                elif is_dup:
                    dup_values.setdefault(key, []).append(
                        (False, rows if clean else None)
                    )
                i = j
                continue
        i += 1
    # 重复语句处置（plan64 日期批二修）：值全同的重复出现无害（首份期望
    # 对所有段都成立）——保留可校验；只有期望互相矛盾（error/success 混排
    # 或结果行不同）才降级不可校验（诚实不校验优于错值校验）。
    for k in seen_dup:
        first = mapping.get(k)
        if first is None:
            mapping[k] = (False, None)
            continue
        conflict = False
        for (e, r) in dup_values.get(k, []):
            if e != first[0] or r != first[1]:
                conflict = True
                break
        if conflict:
            mapping[k] = (False, None)
    return mapping


def convert_file(sql_path: Path, expected_map: dict[str, tuple[bool, list[str] | None]]) -> tuple[str, int, int, int]:
    """返回 (slt 内容, statement 数, query 数, 跳过行数)。"""
    text = sql_path.read_text(encoding="utf-8", errors="replace")
    lines = text.splitlines()
    # 域定义保留白名单（plan65 S22）：只对 json/jsonb 两文件生效——本次解锁
    # 目标是 record 族的域列型（js_int_array_1d / j_ordered_pair 等 6 域）。
    # 全域放开会让 alter_table 的 schema 限定域、insert 的复合基型域、
    # domain.sql 整文件（SKIP_FILES）等不可注册面变成假红，作用域必须收窄。
    keep_domains = sql_path.name in ("json.sql", "jsonb.sql")
    out: list[str] = [
        f"# Converted from PostgreSQL regress: {sql_path.name}",
        "# plan41 W1-2d v2：对照 expected/*.out 保真转换（error 面 + 可解析的 query 结果）",
        "",
    ]
    stmts = queries = skipped = 0
    buf: list[str] = []

    def flush():
        nonlocal stmts, queries
        if not buf:
            return
        sql = "\n".join(buf).strip()
        buf.clear()
        if not sql:
            return
        key = norm(sql)
        exp = expected_map.get(key)
        upper = sql.lstrip().upper()
        if exp and exp[0]:
            out.append("statement error")
            out.append(sql)
            out.append("")
            stmts += 1
        elif upper.startswith("SELECT") and exp and exp[1]:
            ncols = 1 if "\t" not in exp[1][0] else exp[1][0].count("\t") + 1
            out.append("query T" + "T" * (ncols - 1) + " rowsort")
            out.append(sql)
            out.append("----")
            # rowsort 契约（sqllogictest 0.29 runner.rs:980）：crate 只排 actual
            # （rows.sort_unstable()，行级 UTF-8 字节序），pinned 期望块必须**已按
            # 同序写盘**——转换器此前原样拷 PG 原序，多行块全量 mismatch（plan63
            # 批 C 实锤：jsonb_jsonpath 23 块 / 全语料 116 文件受害；单行块无感）。
            # 根修：多行块按行级 UTF-8 字节序排序后写（multiset 不变，仅序变）。
            rows = exp[1]
            if len(rows) > 1:
                rows = sorted(rows, key=lambda r: r.encode("utf-8"))
            for r in rows:
                out.append(r)
            out.append("")
            queries += 1
        elif upper.startswith("SELECT") and (exp is None or exp[1] is None):
            # expected 解析不稳或无配对：降级 statement（结果不校验）
            out.append("statement ok")
            out.append(sql)
            out.append("")
            stmts += 1
        else:
            out.append("statement ok")
            out.append(sql)
            out.append("")
            stmts += 1

    in_skipped_stmt = False
    # plan71 ㉙：CREATE PROCEDURE 白名单收集态——引擎已有过程目录（PROC_CATALOG
    # + handle_call，G-09）与体剥壳（rewrite_dollar_procedure），CALL 依赖定义
    # 语句先落地；此前整段跳过使 create_procedure.slt 31 条 CALL 全级联
    # "not registered"。proc_buf 积累到体终点（$$ 闭合 / END;）后按体形态
    # 判去留：dollar 体 / BEGIN ATOMIC → 保留；引号体（privileges
    # `AS 'select 1'`）/ plpgsql 体（drop_if_exists）仍丢（引擎不支持）。
    in_proc_stmt = False
    proc_buf: list[str] = []
    proc_skipped = 0

    def _proc_decide(joined: str) -> None:
        """体形态判去留：KEEP → 进正常 flush 流水；否则丢弃计数。"""
        nonlocal proc_skipped
        if _PROC_BODY_KEEP.search(joined) and not _PROC_BODY_DROP.search(joined):
            buf.append(joined)
            flush()
        else:
            proc_skipped += 1

    for line in lines:
        stripped = line.strip()
        if not stripped or stripped.startswith("--"):
            continue
        # ①CREATE PROCEDURE 多行体收集（最高优先——`END;`/体内分号都会被
        # 后面的 SKIP_LINE/flush 误吞，必须先于此判定）
        if in_proc_stmt:
            proc_buf.append(line)
            joined = "\n".join(proc_buf)
            # 终点判定用**全 buffer**：`$$;` 单行判 _ends_semicolon 会因本行
            # 内开壳未闭合而假 False（v1 实锚：体拦腰截断）；BEGIN ATOMIC 体
            # 的体内分号不是终点（v2 实锚：ptest1s 截在 INSERT 行），终点 =
            # `END;` 行。
            if _ATOMIC_OPEN.search(joined):
                if re.match(r"^END\s*;", stripped, re.IGNORECASE):
                    _proc_decide(joined)
                    in_proc_stmt = False
                    proc_buf = []
            elif (not _dollar_open(joined)) and _last_top_semicolon(joined) >= 0:
                _proc_decide(joined)
                in_proc_stmt = False
                proc_buf = []
            continue
        # ②CREATE PROCEDURE 语句头（独立于 SKIP_LINE——`CREATE OR REPLACE
        # PROCEDURE` 因 OR REPLACE 间隔不匹配 SKIP_LINE 的 CREATE 组，v3
        # 实锚：ptest5 落空走主路径被体内分号切碎）
        if _PROC_CREATE_START.match(stripped):
            in_proc_stmt = True
            proc_buf = [line]
            joined = "\n".join(proc_buf)
            if (not _dollar_open(joined)) and _last_top_semicolon(joined) >= 0:
                _proc_decide(joined)
                in_proc_stmt = False
                proc_buf = []
            continue
        if in_skipped_stmt:
            # 跳过语句的后续行（多行 CREATE TYPE 等的字段体）——不追加缓冲，
            # 否则孤体片段会以独立语句进入 SLT（ParserError 源头，S5 实证：
            # `i int, ia int[],` 之类残留）。
            skipped += 1
            if _ends_semicolon(stripped):
                in_skipped_stmt = False
            continue
        if SKIP_LINE.match(stripped):
            keep_ddl = COMPOSITE_TYPE_START.match(stripped) or (
                keep_domains
                and (DOMAIN_START.match(stripped) or DROP_DOMAIN_START.match(stripped))
            )
            if keep_ddl:
                # 复合类型/域定义保留（record 函数字段表与列型来源）——多行体
                # 走正常收集，分号所在行 flush。
                buf.append(line)
                if _ends_semicolon(stripped):
                    flush()
                continue
            skipped += 1
            if not _ends_semicolon(stripped):
                in_skipped_stmt = True
            continue
        buf.append(line)
        if _ends_semicolon(stripped):
            flush()
    flush()
    skipped += proc_skipped
    return "\n".join(out), stmts, queries, skipped


def main() -> None:
    src = Path(sys.argv[1] if len(sys.argv) > 1 else "corpus/pg-regress")
    dst = Path(sys.argv[2] if len(sys.argv) > 2 else "corpus/pg-regress-slt")
    # 第三参可选：sql/expected 分离布局的 expected 目录（pgvector-test 同款
    # 顶层 sql/ + expected/，与 pg-regress 的 src/sql 嵌套不同——2026-09-26 收编）
    exp_override = Path(sys.argv[3]) if len(sys.argv) > 3 else None
    sql_dir, exp_dir = src / "sql", src / "expected"
    if not sql_dir.is_dir():
        sql_dir = src
    if exp_override is not None:
        exp_dir = exp_override
    if not sql_dir.is_dir():
        sys.exit(f"源目录不存在：{sql_dir}")

    # 清理旧产物（幂等重转）
    if dst.exists():
        for old in dst.glob("*.slt"):
            old.unlink()
    dst.mkdir(parents=True, exist_ok=True)

    total_stmts = total_queries = total_errors = total_skipped = converted = 0
    for sql_path in sorted(sql_dir.glob("*.sql")):
        if sql_path.name in SKIP_FILES:
            continue
        out_path = exp_dir / (sql_path.stem + ".out")
        expected_map = parse_expected(out_path) if out_path.exists() else {}
        total_errors += sum(1 for e in expected_map.values() if e[0])
        content, stmts, queries, skipped = convert_file(sql_path, expected_map)
        if stmts + queries == 0:
            continue
        (dst / (sql_path.stem + ".slt")).write_text(content, encoding="utf-8")
        total_stmts += stmts
        total_queries += queries
        total_skipped += skipped
        converted += 1

    print(
        f"[pg-regress→slt v2] {converted} 文件：{total_stmts} statements"
        f"（含 error 期望 {total_errors} 条）+ {total_queries} queries，"
        f"跳过 {total_skipped} 行 PG 专有语法"
    )
    print(f"[pg-regress→slt v2] 输出：{dst}")


if __name__ == "__main__":
    main()
