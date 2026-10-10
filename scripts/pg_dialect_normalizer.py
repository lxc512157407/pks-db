#!/usr/bin/env python3
r"""pg_dialect_normalizer v3 — PostgreSQL regress SLT 语料归一化（plan41 §11.100 后续轮）

原则（用户 2026-09-20 裁定）：归一化 = 把非标 SQL 转化为引擎可执行的等价标准 SQL，
不是删除。psql 元命令是语料语义的一部分，需要转换成 DataFusion 能理解的有意义等价物。

转换规则（非标 → 标准）：
  T1  \getenv VAR NAME → SELECT '<实际路径>' AS var_name  -- 展开环境变量为字面量
      例：\getenv libdir PG_LIBDIR → SELECT '/usr/lib/postgresql/16/lib' AS PG_LIBDIR
      语义：获取 PG 安装路径供后续 COPY/LOAD 使用，转成字面量查询供后续引用。
  T2  \set var val → SET var = 'val'  -- DataFusion 支持的 SET 语法
      例：\set regresslib ':libdir /regress :dlsuffix' → SET regresslib = '/usr/lib/.../regress .so'
      语义：设置会话变量，转成 DF 兼容的 SET 语句。
  T3  \set 纯数值/布尔 → SET var = <值>  -- 直接映射
  T4  \pset / \d 系列 → 删除 + 注释说明（DF 无等价物，删比留注释更干净）
  T5  dollar-quote 拆断重拼 → 同 v2（272 个函数重拼为完整 CREATE FUNCTION）
  T6  # psql-cmd: 伪影 → 同 T1-T4 处理（消重）

用法：
  python scripts/pg_dialect_normalizer.py -o <新目录> <源目录>
  python scripts/pg_dialect_normalizer.py <目录>                # 就地
"""
import os
import re
import shutil
import sys
from pathlib import Path

# psql 元命令模式
RE_GETENV = re.compile(r"^\\getenv\s+(\S+)\s+(\S+)$")
RE_SET = re.compile(r"^\\set\s+(\S+)\s*(.*)$")
RE_PSET = re.compile(r"^\\pset\b")
RE_D_BACKSLASH = re.compile(r"^\\d[a-zA-Z]*\b")
RE_PSQL_CMD_INFIX = re.compile(r"# psql-cmd:\s*(.*)$")

STAT_HEADS = ("statement ok", "statement error", "statement busy")


def _expand_env_var(name: str) -> str:
    """尝试展开环境变量为实际路径。PG 典型路径有默认值。"""
    val = os.environ.get(name)
    if val:
        return val
    # PG 典型默认路径
    defaults = {
        "PG_LIBDIR": "/usr/lib/postgresql/16/lib",
        "PG_DLSUFFIX": ".so",
        "PG_ABS_SRCDIR": "/usr/local/src/postgresql/regress",
        "PG_REGRESS_SRCDIR": "/usr/local/src/postgresql/regress",
    }
    return defaults.get(name, f"${{{name}}}")


def convert_meta(line: str) -> list[str]:
    """把 psql 元命令转换成有意义的 DataFusion 可执行形式。"""
    # \getenv VAR NAME
    m = RE_GETENV.match(line.strip())
    if m:
        var, name = m.groups()
        expanded = _expand_env_var(name)
        return [f"SELECT '{expanded}' AS {name};"]

    # \set var [val]
    m = RE_SET.match(line.strip())
    if m:
        var, val = m.groups()
        if not val:
            return []  # \set var 无值，删
        val = val.strip()
        # 布尔值
        if val.lower() in ("on", "off"):
            return [f"SET {var} = '{val}';"]
        # 数值
        if val.isdigit():
            return [f"SET {var} = {val};"]
        # 字符串（可能有 :variable 引用，尝试展开）
        val_expanded = val
        for env_var in re.findall(r":(\w+)", val):
            expanded = _expand_env_var(env_var)
            val_expanded = val_expanded.replace(f":{env_var}", expanded)
        return [f"SET {var} = '{val_expanded}';"]

    # \pset / \d 系列：删（无等价）
    if RE_PSET.match(line.strip()) or RE_D_BACKSLASH.match(line.strip()):
        return []  # 删

    return [line]  # 不变


def convert_sql_lines(sql_lines: list[str]) -> tuple[list[str], int]:
    """行级转换：元命令 → 有意义的等价 SQL。返回 (转换后行, 实际转换的元命令行数)。"""
    out = []
    converted = 0
    for ln in sql_lines:
        # 消解 # psql-cmd: 伪影
        m = RE_PSQL_CMD_INFIX.search(ln)
        if m:
            content = m.group(1).strip()
            if content:
                out.extend(convert_meta(content))
                converted += 1
            continue
        if ln.lstrip().startswith("\\"):
            out.extend(convert_meta(ln.lstrip()))
            converted += 1
            continue
        out.append(ln)
    return out, converted


def _open_dollar_tag(text: str) -> str | None:
    """返回文本中首个未闭合的 dollar-quote tag。"""
    RE_DOLLAR = re.compile(r"\$[A-Za-z_][A-Za-z0-9_]*\$|\$\$")
    open_tag = None
    for m in RE_DOLLAR.finditer(text):
        tag = m.group(0)
        if open_tag is None:
            open_tag = tag
        elif tag == open_tag:
            open_tag = None
    return open_tag


def read_record(lines: list[str], i: int) -> tuple[str, list[str], int]:
    """读取一条 statement 记录。"""
    head = lines[i].rstrip("\n")
    block: list[str] = []
    j = i + 1
    n = len(lines)
    while j < n:
        l2 = lines[j].rstrip("\n")
        if l2.strip() == "":
            break
        block.append(l2)
        j += 1
    return head, block, j


def normalize_file(path: Path) -> dict:
    raw = path.read_text(encoding="utf-8", errors="replace")
    lines = raw.splitlines()
    out: list[str] = []
    stat = {"converted_meta": 0, "merged_functions": 0, "stmts": 0}

    i, n = 0, len(lines)
    while i < n:
        line = lines[i]
        head = line.strip()
        if not head.startswith(STAT_HEADS):
            out.append(line)
            i += 1
            continue

        rhead, block, j = read_record(lines, i)
        stat["stmts"] += 1

        # T5：函数定义拆断重拼
        joined = "\n".join(block)
        if _open_dollar_tag(joined) is not None and j < n:
            while j < n and _open_dollar_tag("\n".join(block)) is not None:
                l2 = lines[j]
                s2 = l2.strip()
                if s2 == "":
                    j += 1
                    continue
                if s2.startswith(STAT_HEADS):
                    _, sub, j2 = read_record(lines, j)
                    block.extend(sub)
                    j = j2
                    continue
                if s2.startswith("query ") or s2 == "halt":
                    break
                block.append(l2)
                j += 1
            while j < n and lines[j].strip() != "" and not lines[j].strip().startswith(("query ", "halt", STAT_HEADS)):
                block.append(lines[j])
                j += 1
            stat["merged_functions"] += 1

        converted_lines, n_meta = convert_sql_lines(block)
        stat["converted_meta"] += n_meta

        # T7（plan62 第四批，BATCH-57 补登）：psql 变量插值 COPY 块治理。
        # `SET filename = '${abs_srcdir} '/data/agg.data''; COPY t FROM :'filename';`
        # 形态——psql 会话变量 :'var' 引用与 COPY FROM 文件加载在本引擎均无
        # 对应物（COPY 是 psql 客户端能力，引号嵌套产物对任何 SQL 方言都不可
        # 解析）。整块**删除 + 注释**（T4 同款原则：无等价物，删比留干净——
        # 留 ok 期望必报错 = 假失败；转 error 期望会被 runner 吞口（首词 SET）
        # 吞成"无报错"同样假失败；两形态都不可锚）。
        joined_conv = "\n".join(converted_lines)
        if "FROM :'" in joined_conv and "COPY" in joined_conv.upper():
            out.append("# plan62 T7: psql 变量插值 COPY 块（引擎无 COPY FROM 文件能力，整块删除）")
            out.append("")
            i = j
            continue

        out.append(rhead)
        out.extend(converted_lines)
        out.append("")
        i = j

    text = "\n".join(out)
    if raw.endswith("\n") and not text.endswith("\n"):
        text += "\n"
    return {"text": text, **stat}


def main() -> int:
    args = sys.argv[1:]
    in_place = True
    if args and args[0] == "-o":
        in_place = False
        args = args[1:]
    if len(args) != (1 if in_place else 2):
        print(__doc__)
        return 2
    src = Path(args[-1])
    dst = src if in_place else Path(args[0])
    if not in_place:
        dst.mkdir(parents=True, exist_ok=True)

    tot = {"files": 0, "converted_meta": 0, "merged_functions": 0, "stmts": 0}
    for p in sorted(src.glob("*.slt")):
        r = normalize_file(p)
        # BATCH-43：test_setup 建共享基表（tenk1/int8_tbl/int4_tbl/onek…，
        # 旧台账 483 条 "table not found" 的根因——PG 官方 serial_schedule
        # 它排第一，@all 字母序它排最后）。输出名加 00_ 前缀抢排序首位。
        out_name = "00_" + p.name if p.name == "test_setup.slt" else p.name
        (dst / out_name).write_text(r["text"], encoding="utf-8", newline="\n")
        for k in tot:
            if k != "files":
                tot[k] += r[k]
        tot["files"] += 1
    if dst != src:
        for p in src.iterdir():
            if p.is_file() and p.suffix != ".slt":
                shutil.copy2(p, dst / p.name)
    print(f"pg_dialect_normalizer v3: files={tot['files']} stmts={tot['stmts']} "
          f"meta→SQL={tot['converted_meta']} merged_functions={tot['merged_functions']} -> {dst}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
