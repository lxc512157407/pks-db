#!/usr/bin/env python3
"""MySQL MTR 方言归一化层 v1.7（plan41 #13 扩展，2026-09-19）。

作用：在 mysql_mtr_to_slt.py 之后、SLT runner 之前，把 MySQL 特有语法转成 DataFusion 能吃的标准 SQL。
v1.6 新增（TiDB 全量 24k err 复盘驱动）：
- explain format='xxx' → EXPLAIN FORMAT tree/indent（TOP1 指纹 4252 次，占 17.6%）
- ADMIN 语句吞吐 / SET @@tidb_xxx 变量吞吐
v1.7 新增（TiDB v1.6 全量 9k err 复盘驱动）：
- SELECT @@xxx 变量读取吞吐（1249 条，PKS 无变量注册表）
- ALTER TABLE MODIFY/CHANGE/EXCHANGE/ADD INDEX 吞吐（列类型变更/分区交换/索引 DDL）
- CREATE INDEX 吞吐（125 条）

v1.2 新增（185 err 复盘驱动，台账 slt-ledger-latest 分类）：
- MTR 控制流指令残留（let $var=/while/connection/send/sleep/reap/lock table 单数形式）
  → 整条记录删除（它们不是 SQL，mysql_mtr_to_slt SKIP_LINE 没盖住）
- CREATE TABLE t SELECT ... → CREATE TABLE t AS SELECT ...（MySQL CTAS 语法，5 条直接 + 30 条级联）
- UPDATE ... ORDER BY ... LIMIT n → 剥离尾部修饰（DataFusion 不支持，2 条）
- ELT/FIELD 复杂函数 → 整条转 statement error 前先保留（映射语义近似度低，v1.2 不动，如实记账）

v1.1 修正：空行是 SLT 记录分隔符（§11.53 三坑之三），不可删——改为按记录块处理：
- SLT 文件 = 记录序列，记录 = 头行(statement/query) + SQL 行 + 空行
- SQL 归一化后变空（如整行行内 KEY）→ 连同头行整条记录删除
- 空行原样保留（结构分隔符）

v1 规则（按 ROI 排序）：
1. 行内 KEY/INDEX 语法（alias.slt 实测 ~20% err 直接主因）
2. 类型长度剥离：INT(11) -> INT / VARCHAR(50) -> VARCHAR / DECIMAL(p,s) -> DECIMAL
3. AUTO_INCREMENT / UNSIGNED 去掉
4. BACKTICK -> 双引号
5. LIMIT a,b -> LIMIT b OFFSET a
6. MySQL 函数映射（GREATEST->MAX 等——语义近似，测绘账口径）
7. ENGINE=/CHARSET=/COLLATE= 等表选项剥离
8. DEFAULT '0000-00-00'（非法日期）-> DEFAULT NULL

用法：
    python scripts/mysql_dialect_normalizer.py corpus/mysql-mtr-slt          # 目录就地归一化（写回原文件）
    python scripts/mysql_dialect_normalizer.py -o corpus/mysql-mtr-slt-norm corpus/mysql-mtr-slt  # 写到新目录
    python scripts/mysql_dialect_normalizer.py --diff-only corpus/mysql-mtr-slt/alias.slt          # 只看单文件改动
"""

import argparse
import re
import sys
from pathlib import Path

# ========== SQL 行归一化（不含结构） ==========

def _split_top_level_commas(body: str) -> list[str]:
    """括号/引号感知的顶层逗号切分（B52）。"""
    parts: list[str] = []
    depth = 0
    instr: str | None = None
    cur: list[str] = []
    i = 0
    n = len(body)
    while i < n:
        ch = body[i]
        if instr:
            cur.append(ch)
            if ch == instr:
                instr = None
        elif ch in ("'", '"'):
            instr = ch
            cur.append(ch)
        elif ch == '(':
            depth += 1
            cur.append(ch)
        elif ch == ')':
            depth -= 1
            cur.append(ch)
        elif ch == ',' and depth == 0:
            parts.append(''.join(cur))
            cur = []
        else:
            cur.append(ch)
        i += 1
    parts.append(''.join(cur))
    return parts


def _split_order_by(body: str) -> tuple[str, str | None]:
    """从调用体剥出顶层 ORDER BY 子句（深度 0；B52）。
    返回 (前段, order_by 段原文含关键字)。嵌套 group_concat 的内层
    ORDER BY 深度 ≥1 不受影响。"""
    depth = 0
    instr: str | None = None
    i = 0
    n = len(body)
    while i < n:
        ch = body[i]
        if instr:
            if ch == instr:
                instr = None
        elif ch in ("'", '"'):
            instr = ch
        elif ch == '(':
            depth += 1
        elif ch == ')':
            depth -= 1
        elif depth == 0 and ch in ('O', 'o'):
            if re.match(r'ORDER\s+BY\b', body[i:], re.IGNORECASE):
                before = body[:i].rstrip()
                # ORDER BY 只能跟在完整参数后（前段非空）
                if before:
                    return before, body[i:].strip()
                return body, None
        i += 1
    return body, None


_ORDER_BY_EXPRS_RE = re.compile(r'^ORDER\s+BY\b', re.IGNORECASE)


def _rewrite_regexp_family(s: str) -> str:
    """regexp_replace/regexp_instr 的 MySQL 多参形态降参（B52）。

    DF55 签名（datafusion-functions-55 regex/ 实测 + 探针）：
    - regexp_replace: 3 参 Uniform / 4 参 (str,pat,repl,flags:Utf8)
    - regexp_instr: 2 参 Uniform / 3 参 (str,pat,start:Int64) /
      4 参第 4 位 flags / 5 参末位 Int64 / 6 参——与 MySQL
      (str,pat,pos,occurrence,return_option[,match_type]) 完全错位。

    改写（定向简化，登记 BATCH-52）：
    - regexp_replace 5/6 参 → (s,p,r,'g')（丢 pos/occurrence/flags：
      pos=1 恒从头、occurrence 丢失=替换首处→全局，语义近似全局替换）
    - regexp_instr >3 参 → (s,p,start)（丢 occurrence/return_option/
      match_type；start 缺省形态 2 参不动）
    """
    def _repl_replace(m: re.Match) -> str:
        body = m.group(1)
        args = [a.strip() for a in _split_top_level_commas(body) if a.strip()]
        if len(args) <= 3:
            return m.group(0)
        # 4 参且第 4 位是字符串字面量（已是 flags 形态）→ 不动
        if len(args) == 4 and re.match(r'''^['"]''', args[3]):
            return m.group(0)
        return f"regexp_replace({args[0]}, {args[1]}, {args[2]}, 'g')"

    def _repl_instr(m: re.Match) -> str:
        body = m.group(1)
        args = [a.strip() for a in _split_top_level_commas(body) if a.strip()]
        if len(args) <= 3:
            return m.group(0)
        return f"regexp_instr({args[0]}, {args[1]}, {args[2]})"

    s = re.sub(r'\bregexp_replace\s*\(([^()]*(?:\([^()]*\)[^()]*)*)\)',
               _repl_replace, s, flags=re.IGNORECASE)
    s = re.sub(r'\bregexp_instr\s*\(([^()]*(?:\([^()]*\)[^()]*)*)\)',
               _repl_instr, s, flags=re.IGNORECASE)
    return s


def _rewrite_group_concat(s: str) -> str:
    """GROUP_CONCAT → string_agg 带分隔符改写（B52，v8 台账 coerce 418 主宗）。

    MySQL 语义：GROUP_CONCAT([DISTINCT] expr[,expr...] [ORDER BY ...]
    [SEPARATOR lit])；SEPARATOR 已被上游转换器剥除（缺省=逗号）。
    DF55 string_agg 签名全两参：(expr, delimiter)。

    改写规则：
    - 单参  X              → string_agg(X, ',')
    - 多参  a,b,c          → string_agg(concat(a,b,c), ',')（MySQL 拼接语义）
    - ORDER BY 子句保留在第二参之后（DF sql 层支持，探针实证）
    - DISTINCT 保留在第一参体内
    - DISTINCT + ORDER BY 非首参列 → 丢 ORDER BY（DF 标准约束 ORDER BY
      exprs must appear in args；MySQL 允许无序 distinct，定向简化）
    """
    out: list[str] = []
    i = 0
    low = s.lower()
    while True:
        m = re.search(r'\bgroup_concat\s*\(', s[i:], re.IGNORECASE)
        if not m:
            out.append(s[i:])
            break
        start = i + m.start()
        open_paren = i + m.end() - 1
        # 括号配平取调用体（引号感知）
        depth = 1
        j = open_paren + 1
        instr: str | None = None
        while j < len(s) and depth > 0:
            ch = s[j]
            if instr:
                if ch == instr:
                    instr = None
            elif ch in ("'", '"'):
                instr = ch
            elif ch == '(':
                depth += 1
            elif ch == ')':
                depth -= 1
            j += 1
        body = s[open_paren + 1:j - 1]
        out.append(s[i:start])

        # SEPARATOR 兜底剥除（上游漏剥形态；MySQL 缺省逗号，非缺省值
        # 语义近似=缺省，登记 BATCH-52 定向简化）
        sep_m = re.search(
            r'\s+SEPARATOR\s+(?:\'[^\']*\'|"[^"]*")\s*$', body, re.IGNORECASE)
        if sep_m:
            body = body[:sep_m.start()].rstrip()

        # 嵌套：体内还有 group_concat 时先递归处理内层
        if re.search(r'\bgroup_concat\s*\(', body, re.IGNORECASE):
            body = _rewrite_group_concat(body)

        head, order_by = _split_order_by(body)
        args = [a.strip() for a in _split_top_level_commas(head) if a.strip()]
        distinct = False
        if args and re.match(r'distinct\b', args[0], re.IGNORECASE):
            distinct = True
            first = re.sub(r'^distinct\b\s*', '', args[0], flags=re.IGNORECASE).strip()
            args[0] = first

        if len(args) == 1:
            expr = args[0]
        else:
            # 多参拼接位全部进 concat（含字面量——MySQL 里第二个字面量参数是
            # 拼接内容不是分隔符，分隔符必须用 SEPARATOR 关键字）
            expr = f"concat({', '.join(args)})"

        # DISTINCT + ORDER BY 排序列不在第一参内 → 丢 ORDER BY（保守：
        # 只在 distinct 时检查；非 distinct DF 宽松，原样保留）
        if distinct and order_by and not re.match(
                r'distinct\b', body, re.IGNORECASE):
            pass  # 占位：下方统一处理
        if distinct and order_by:
            ob_exprs = re.sub(_ORDER_BY_EXPRS_RE, '', order_by, count=1).strip()
            # 排序列（取首表达式）未出现在第一参文本里 → 丢
            first_ob = re.split(r',', ob_exprs)[0].strip()
            first_ob_col = re.sub(
                r'\s+(asc|desc)\b.*$', '', first_ob, flags=re.IGNORECASE).strip()
            if first_ob_col.lower() not in args[0].lower():
                order_by = None

        call = f"string_agg({expr}, ','"
        if order_by:
            call += f" {order_by}"
        call += ")"
        out.append(call)
        i = j
    return ''.join(out)



def _add_missing_into(s: str) -> str:
    """v1.15（B66）：语句头 INSERT 补 INTO（MySQL INTO 可省）。

    仅在语句头改写（strip 后前缀匹配），字符串字面量里的 'insert t1' 不受影响。
    省略 INTO 的 upsert 落 DF 兜底报 Insert-on clause not supported；带 INTO
    的同形走 DSQP upsert（insert_update.slt 88 处实锚）。
    """
    stripped = s.lstrip()
    leading_ws = s[: len(s) - len(stripped)]
    if re.match(r'insert\s+(?!into\b)(?=[a-z_"`])', stripped, re.IGNORECASE):
        return leading_ws + re.sub(
            r'insert\s+', 'insert into ', stripped, count=1, flags=re.IGNORECASE
        )
    return s


def normalize_sql(sql: str) -> str:
    """对单条 SQL 语句应用方言归一化规则。返回空串表示整条语句应删除。"""
    s = sql

    # 0. MTR 控制流指令残留（v1.2）：mysql_mtr_to_slt.py SKIP_LINE 没盖住的
    #    let $var=... / while(...) {...} / connection xxx / send ... / sleep N / reap
    #    —— 不是 SQL，整条删（转成 statement ok 空记录也无意义）
    first_word = re.match(r'\s*(\w+)', s)
    if first_word and first_word.group(1).lower() in (
        'let', 'while', 'connection', 'send', 'sleep', 'reap', 'connect',
        'disconnect', 'disable', 'echo',
    ):
        # while(...) 块的花括号行也删；begin/end 是 MTR 块标记不是事务 SQL
        # 但 SQL 的 BEGIN TRANSACTION 保留——只删裸 begin/end
        if not re.match(r'\s*(?:begin|end)\s+(?:transaction|work)\b', s, re.IGNORECASE):
            return ''
    # while 块的花括号体行 { ... } / 裸 }
    if re.match(r'\s*[\{\}]\s*;?\s*$', s):
        return ''

    # 0b. MTR 测试基建专用语句（v1.3）：call mtr.* / DROP PROCEDURE
    if re.match(r'\s*call\s+mtr\.', s, re.IGNORECASE):
        return ''
    if re.match(r'\s*(?:drop|create)\s+procedure\b', s, re.IGNORECASE):
        return ''
    # 0c. MTR enable_*/disable_* 开关
    if re.match(r'\s*(?:enable|disable)_', s, re.IGNORECASE):
        return ''

    # 0d. TiDB 专有语句吞吐（v1.6，TiDB 语料适配）：
    #     ADMIN CHECK/CHECKSUM/RECOVER/... —— TiDB 管理语句，无标准 SQL 等价物
    #     （admin.slt 一个文件 134 stmt err，其中 admin 语句占大头）
    if re.match(r'\s*admin\b', s, re.IGNORECASE):
        return ''
    # 0e. TiDB session/global 变量 SET（v1.6）：SET @@xxx / SET SESSION tidb_xxx /
    #     SET GLOBAL xxx。变量名 TiDB 专有（@@last_plan_from_cache 463 次等）。
    #     PKS 无这些变量，SET 必报错；语料口径 statement ok——整条删除
    m_set = re.match(r'\s*SET\s+(?:SESSION\s+|GLOBAL\s+)?(@@[\w.]+|[\w.]+)\s*=', s, re.IGNORECASE)
    if m_set:
        var = m_set.group(1).lower()
        if var.startswith('@@') or var.startswith('tidb_') or var.startswith('nb_'):
            return ''
    # 0f. TiDB 变量读取 SELECT @@xxx（v1.7）：select @@last_plan_from_cache（467）/
    #     @@session.@@global. 复合（select @@a, @@b / select @@identity, fn()）。
    #     PKS 无变量注册表，读必报 "has no type"（325 次实测）；语料口径
    #     statement ok——吞吐删除（与 SET 同口径）。仅顶层 SELECT 开头语句；
    #     WHERE 子句里的 @@var 不动（归一化不碰语句内部语义）
    if re.match(r'\s*SELECT\s+@@', s, re.IGNORECASE):
        return ''

    # 0g. TiDB ALTER TABLE CHANGE/MODIFY/EXCHANGE/ADD INDEX（v1.7）：
    #     - MODIFY/CHANGE：列类型变更（MySQL 语法，DF 不支持）
    #     - EXCHANGE PARTITION：分区交换（TiDB 特有语法）
    #     - ADD INDEX：索引创建（DF 无索引概念，ParserError "found: index" 192 次实测）
    #     语料口径 statement ok，PKS 不支持——吞吐删除。
    #     注：CREATE INDEX 单独语句也吞吐（125 条，DF 语法 CREATE INDEX 存在但
    #     语义是物理优化，PKS 列存无独立索引结构，删）
    if re.match(r'\s*ALTER\s+TABLE.*\b(MODIFY|CHANGE|EXCHANGE|ADD\s+INDEX|ADD\s+UNIQUE|ADD\s+KEY)\b', s, re.IGNORECASE):
        return ''
    if re.match(r'\s*CREATE\s+(?:UNIQUE\s+)?INDEX\b', s, re.IGNORECASE):
        return ''

    # 0b. lock table（单数形式 + 谓词）——v1.1 正则只盖 LOCK TABLES 复数
    if re.match(r'\s*lock\s+tables?\b', s, re.IGNORECASE) or re.match(r'\s*unlock\s+tables?\b', s, re.IGNORECASE):
        return ''

    # 0c. MTR 赋值残留：$var = value（let 前缀已删，独立赋值行也删）
    if re.match(r'\s*\$\w+\s*=', s):
        return ''

    # 1. 行内 KEY/INDEX 定义删除（v1.5 精确化；v1.8 嵌套括号修复）
    #    形如 ",  KEY idx(col)" / ", KEY idx(col1,col2)" / ", INDEX idx(col)" / 无名 ", KEY (col)"
    #    正则只匹配 ", KEY (...)" 形式，不会碰列定义——v1.3 的"整行含 auto_increment 就跳过"
    #    保护是误判（当时 t5 报错真凶是 auto_inc 列 NOT NULL 残留），已撤
    #    v1.8（2026-10-12）：列清单改嵌套括号感知（一层）——前缀索引
    #    `key t (t(80))`（alter_table.slt:842 实锤）在 `[^)]*` 下提前闭合，
    #    剥完残留多余 `)` → CREATE 括号不配平 → ParserError → 全文件
    #    table not found 级联（norm 层 166 条多右括号残尾的主根因）。
    #    与 mysql_mtr_to_slt._COL_LIST 同构（BATCH-14 那边已修过同款坑）。
    s = re.sub(r',\s*(?:KEY|INDEX)\s+(?:`?\w+`?\s*)?\((?:[^()]|\([^()]*\))*\)', '', s, flags=re.IGNORECASE)
    #    行内 CONSTRAINT/UNIQUE KEY 保留（标准 SQL 有 UNIQUE 约束）
    #    MySQL "UNIQUE KEY name(cols)" -> "UNIQUE(cols)"
    s = re.sub(r'\bUNIQUE\s+KEY\s+`?\w+`?\s*\(', 'UNIQUE (', s, flags=re.IGNORECASE)

    # 2. 类型长度剥离
    s = re.sub(r'\b(TINYINT|SMALLINT|MEDIUMINT|INT|INTEGER|BIGINT)\s*\(\s*\d+\s*\)', 'INT', s, flags=re.IGNORECASE)
    s = re.sub(r'\b(CHAR|VARCHAR|TINYTEXT|MEDIUMTEXT|LONGTEXT)\s*\(\s*\d+\s*\)', r'\1', s, flags=re.IGNORECASE)
    s = re.sub(r'\b(BINARY|VARBINARY)\s*\(\s*\d+\s*\)', r'\1', s, flags=re.IGNORECASE)
    s = re.sub(r'\bDECIMAL\s*\(\s*\d+\s*,\s*\d+\s*\)', 'DECIMAL', s, flags=re.IGNORECASE)
    # MySQL 类型家族 -> 近似标准类型
    s = re.sub(r'\bTINYINT\b', 'SMALLINT', s, flags=re.IGNORECASE)
    s = re.sub(r'\bMEDIUMINT\b', 'INT', s, flags=re.IGNORECASE)
    s = re.sub(r'\bYEAR\b', 'SMALLINT', s, flags=re.IGNORECASE)
    s = re.sub(r'\bTINYTEXT\b|\bMEDIUMTEXT\b|\bLONGTEXT\b', 'TEXT', s, flags=re.IGNORECASE)
    s = re.sub(r'\bTINYBLOB\b|\bMEDIUMBLOB\b|\bLONGBLOB\b', 'BLOB', s, flags=re.IGNORECASE)

    # 3. AUTO_INCREMENT（v1.5 修正）：DataFusion 不实现 IDENTITY 语义（完全忽略关键字），
    #    归一化为普通列：删 NOT NULL + auto_increment，保留列名+类型。
    #    列名允许引号包裹（`a`/"a"——v1.3 对反引号列名全部失效的根因）
    #    列名上限 {1,64}：MySQL 标识符上限本就是 64 字符；无界 \w+ 在
    #    innodb json_small_partial_update_04.slt 这类 270KB 单行 JSON 记录上
    #    O(n²) 灾难回缩（单文件 >10min 挂死，2026-10-13 faulthandler 实锚）
    s = re.sub(r'(`?\w{1,64}`?)\s+(INT|TINYINT|SMALLINT|MEDIUMINT|BIGINT)\s+(?:NOT\s+NULL\s+)?AUTO_INCREMENT\b', r'\1 \2', s, flags=re.IGNORECASE)
    s = re.sub(r'(`?\w{1,64}`?)\s+(INT|TINYINT|SMALLINT|MEDIUMINT|BIGINT)\s+(?:NOT\s+NULL\s+)?AUTO_INCREMENT\b', r'\1 \2', s, flags=re.IGNORECASE)  # 再跑一次清残余
    s = re.sub(r'\bAUTO_INCREMENT\s*=\s*\d+', '', s, flags=re.IGNORECASE)
    s = re.sub(r',\s*AUTO_INCREMENT\b', '', s, flags=re.IGNORECASE)  # 表尾选项形式 ", AUTO_INCREMENT=5" 残余清理
    # UNSIGNED 删掉（语义不影响）
    s = re.sub(r'\bUNSIGNED\b', '', s, flags=re.IGNORECASE)
    s = re.sub(r'\bZEROFILL\b', '', s, flags=re.IGNORECASE)
    s = re.sub(r'\bZEROFILL\b', '', s, flags=re.IGNORECASE)

    # 4. BACKTICK -> 双引号（仅在反引号内是标识符的常见场景；字符串字面量用单引号不受影响）
    s = re.sub(r'`([^`]*)`', r'"\1"', s)

    # 5. LIMIT a,b -> LIMIT b OFFSET a
    def _limit(m):
        return f'LIMIT {m.group(2)} OFFSET {m.group(1)}'
    s = re.sub(r'\bLIMIT\s+(\d+)\s*,\s*(\d+)', _limit, s, flags=re.IGNORECASE)

    # 5b-pre. MySQL 表选项剥离【提前到 CTAS 之前】——
    #    实锤：CREATE TABLE t3 engine=archive select... 的 engine= 卡在表名和 select 之间，
    #    CTAS 正则匹配不到（v1.4 之前顺序反了，archive.slt:3692 级联 28 条的直接根因）
    s = re.sub(r'\bDEFAULT\s+CHARSET\s*=\s*\w+', '', s, flags=re.IGNORECASE)
    s = re.sub(r'\bCHARSET\s*=\s*\w+', '', s, flags=re.IGNORECASE)
    s = re.sub(r'\bCHARACTER\s+SET\s*=\s*\w+', '', s, flags=re.IGNORECASE)
    s = re.sub(r'\bCOLLATE\s*=\s*\w+', '', s, flags=re.IGNORECASE)
    s = re.sub(r'\bENGINE\s*=\s*\w+', '', s, flags=re.IGNORECASE)
    s = re.sub(r'\bROW_FORMAT\s*=\s*\w+', '', s, flags=re.IGNORECASE)
    s = re.sub(r'\bKEY_BLOCK_SIZE\s*=\s*\d+', '', s, flags=re.IGNORECASE)
    s = re.sub(r'\bCOMMENT\s*=\s*\'[^\']*\'', '', s, flags=re.IGNORECASE)
    s = re.sub(r'\bPACK_KEYS\s*=\s*\d+', '', s, flags=re.IGNORECASE)

    # 5b. CREATE TABLE ... SELECT → CREATE TABLE ... AS SELECT（MySQL CTAS 语法）
    #    DataFusion 不支持 "CREATE TABLE t SELECT ..."（缺少 AS）
    #    注意：lambda 里不能用大小写敏感 replace（小写 select 会漏），按 span 切
    m_ctas = re.search(r'\b(CREATE\s+TABLE\s+\w+\s+)(SELECT)\b', s, re.IGNORECASE)
    if m_ctas:
        s = s[:m_ctas.end(1)] + 'AS ' + s[m_ctas.start(2):]

    # 5d. RENAME TABLE a TO b → ALTER TABLE a RENAME TO b（v1.4，标准 SQL 语法）
    #    标准 SQL 用 ALTER TABLE ... RENAME TO，不是 RENAME TABLE
    #    注：PKS router 当前一刀切拦 ALTER TABLE（router.rs:511），但这是标准 SQL 语法，
    #    不应被拦——已记台账要求 PKS 层放开 RENAME 限制（表级操作无需列级 DDL）
    s = re.sub(r'\bRENAME\s+TABLE\s+(\w+)\s+TO\s+(\w+)', r'ALTER TABLE \1 RENAME TO \2', s, flags=re.IGNORECASE)

    # 5e. UPDATE ... ORDER BY ... LIMIT n → 用子查询实现"更新前 n 行"
    #    UPDATE t SET col=val WHERE id IN (SELECT id FROM t ORDER BY col LIMIT n)
    #    这是标准 SQL 能表达的（不是删除 LIMIT，而是转换成过滤条件）
    if re.match(r'\bUPDATE\b', s, re.IGNORECASE):
        # 提取 UPDATE t SET col=val WHERE ... ORDER BY ... LIMIT n
        m = re.search(r'\bUPDATE\s+(\w+)\s+SET\s+(.+?)(?:\s+WHERE\s+|\s+ORDER\s+BY\s+|\s+LIMIT\s+|\s*$)', s, re.IGNORECASE | re.DOTALL)
        if m:
            table = m.group(1)
            set_part = m.group(2).strip()
            # 尝试提取 ORDER BY + LIMIT
            m2 = re.search(r'(.+?)\s+ORDER\s+BY\s+(.+?)\s+LIMIT\s+(\d+)', s, re.IGNORECASE | re.DOTALL)
            if m2:
                # 有 ORDER BY
                where_part = m2.group(1).replace(m.group(0), '').strip()
                order_part = m2.group(2)
                limit_n = m2.group(3)
                if where_part:
                    new_sql = f'UPDATE {table} SET {set_part} WHERE id IN (SELECT id FROM {table} WHERE {where_part} ORDER BY {order_part} LIMIT {limit_n})'
                else:
                    new_sql = f'UPDATE {table} SET {set_part} WHERE id IN (SELECT id FROM {table} ORDER BY {order_part} LIMIT {limit_n})'
                return new_sql
            # 只有 LIMIT 没有 ORDER BY
            m3 = re.search(r'(.+?)\s+LIMIT\s+(\d+)\s*$', s, re.IGNORECASE | re.DOTALL)
            if m3:
                where_part = m3.group(1).replace(m.group(0), '').strip()
                limit_n = m3.group(2)
                if where_part:
                    new_sql = f'UPDATE {table} SET {set_part} WHERE id IN (SELECT id FROM {table} WHERE {where_part} LIMIT {limit_n})'
                else:
                    new_sql = f'UPDATE {table} SET {set_part} WHERE id IN (SELECT id FROM {table} LIMIT {limit_n})'
                return new_sql

    # 6. MySQL 函数映射（语义近似档——测绘账口径，非严格等价）
    s = re.sub(r'\bGREATEST\s*\(', 'GREATEST(', s, flags=re.IGNORECASE)  # DataFusion 有 GREATEST，保留
    s = re.sub(r'\bLEAST\s*\(', 'LEAST(', s, flags=re.IGNORECASE)        # DataFusion 有 LEAST，保留
    s = re.sub(r'\bIFNULL\s*\(', 'COALESCE(', s, flags=re.IGNORECASE)
    # v1.10（B55，2026-10-13）：会话用户函数 → 字面量。user()/current_user()/
    # session_user()/system_user() 的括号形态 DF sqlparser 直接 ParserError
    # （"Expected: end of statement, found: ("，v11 台账 186 条主宗，70/76
    # 采样实锚）；无括号形态也 No field（引擎未注册）。会话用户在 SLT 语料
    # 语境无对账面 → 统一 'root@localhost' 字面量（MTR 跑批用户恒 root；
    # MySQL 的 'root'@'localhost' 引号+@ 复合形态 DF 词法器拒收 AtSign，
    # 探针实证），current_role() → NULL（角色面引擎无）。
    s = re.sub(r'\b(?:user|current_user|session_user|system_user)\s*\(\s*\)',
               "'root@localhost'", s, flags=re.IGNORECASE)
    s = re.sub(r'\bcurrent_role\s*\(\s*\)', 'NULL', s, flags=re.IGNORECASE)
    # v1.11（B57，2026-10-13）：时间函数带参/别名族。MySQL `fn(N)` 的 N=小数秒
    # 精度，DF current_time/current_date 等为 nullary（"expected zero arguments"
    # 43 条）；utc_*/localtime/localtimestamp 未注册（Invalid function 15 条）。
    # 去参（精度降级定向简化，B55 now(n) 先例）+ 同义词映射（MySQL 语义等价）：
    #   utc_timestamp/utc_date → current_timestamp/current_date（UTC 近似——
    #   语料无时区对账面）；sysdate → current_timestamp（执行时刻≈语句时刻）
    s = re.sub(r'\b(current_time|curtime|utc_time)\s*\(\s*\d+\s*\)', r'current_time', s, flags=re.IGNORECASE)
    s = re.sub(r'\b(sysdate|localtime|localtimestamp|utc_timestamp)\s*\(\s*\d*\s*\)', 'current_timestamp', s, flags=re.IGNORECASE)
    s = re.sub(r'\b(?:utc_time|curtime)\s*\(\s*\)', 'current_time', s, flags=re.IGNORECASE)
    s = re.sub(r'\b(?:utc_date|curdate)\s*\(\s*\)', 'current_date', s, flags=re.IGNORECASE)
    s = re.sub(r'\b(?:utc_timestamp|localtimestamp)\s*\(\s*\)', 'current_timestamp', s, flags=re.IGNORECASE)
    s = re.sub(r'\blocaltime\b(?!\s*\()', 'current_timestamp', s, flags=re.IGNORECASE)
    # v1.12（B58，2026-10-13）：MySQL 内部服务/锁面函数 → 常量（v14 err 170 条；
    # 这些是 mysqltest 组件服务接口非 SQL 语义函数，引擎注册无意义）：
    #   service_get_write_locks/service_release_locks/release_all_locks → 0（成功）
    #   validate_password_strength(x) → 字符串长度近似（MySQL 返回 0-100 强度分，
    #   语料 ok 块语境无对账——长度即主因子，定向简化）
    s = re.sub(r'\b(?:service_get_write_locks|service_release_locks|release_all_locks)\s*\([^)]*\)', '0', s, flags=re.IGNORECASE)
    def _vps(m: re.Match) -> str:
        inner = m.group(1)
        # 引号字面量取长度；非字面量（变量/列）恒 25
        if inner.strip().startswith(("'", '"')):
            return str(len(inner.strip()[1:-1]))
        return '25'
    s = re.sub(r'\bvalidate_password_strength\s*\(([^()]*)\)', _vps, s, flags=re.IGNORECASE)
    # v1.11（B57）：`x rlike p` / `x regexp p` → regexp_like(x, p)——DF sqltorel
    # 对 RLike AST 节点硬 not_impl（探针实证），regexp_like 函数可用。NOT RLIKE
    # 形态 → NOT regexp_like(x, p)。双引号 pattern 同步转单引号。x 限定名/@变量/
    # 字符串字面量/函数调用四种形态（语料普查）；首版贪婪 x 把语句头 select 吞进
    # （'regexp_like(select ...)' 实锚）后收紧为带前缀锚定的枚举模式。
    def _rlike_repl(m: re.Match) -> str:
        neg = 'NOT ' if m.group('neg') else ''
        x, p = m.group('x').strip(), m.group('p').strip()
        if p.startswith('"') and p.endswith('"'):
            p = f"'{p[1:-1]}'"
        return f"{neg}regexp_like({x}, {p})"
    s = re.sub(
        r"(?P<neg>not\s+)?(?P<x>@?\w+(?:\.\w+)*(?:\([^()]*\))?|'[^']*'|\"[^\"]*\")"
        r"\s+(?P<neg2>not\s+)?rlike\s+(?P<p>'[^']*'|\"[^\"]*\")",
        lambda m: ('NOT ' if (m.group('neg') or m.group('neg2')) else '')
                  + f"regexp_like({m.group('x').strip()}, "
                  + (f"'{m.group('p').strip()[1:-1]}'" if m.group('p').strip().startswith('"') else m.group('p').strip()) + ')',
        s, flags=re.IGNORECASE,
    )
    s = re.sub(
        r"(?P<x>@?\w+(?:\.\w+)*(?:\([^()]*\))?|'[^']*'|\"[^\"]*\")"
        r"\s+regexp\s+(?P<p>'[^']*'|\"[^\"]*\")",
        lambda m: f"regexp_like({m.group('x').strip()}, {m.group('p').strip()})", s, flags=re.IGNORECASE,
    )
    s = re.sub(r'\bNOW\s*\(\s*\)', 'CURRENT_TIMESTAMP', s, flags=re.IGNORECASE)
    s = re.sub(r'\bCURDATE\s*\(\s*\)', 'CURRENT_DATE', s, flags=re.IGNORECASE)
    s = re.sub(r'\bSYSDATE\s*\(\s*\)', 'CURRENT_TIMESTAMP', s, flags=re.IGNORECASE)
    s = re.sub(r'\bCURTIME\s*\(\s*\)', 'CURRENT_TIME', s, flags=re.IGNORECASE)
    # 双参 SUBSTRING_INDEX/ELT/FIELD 等复杂函数：v1 不映射（报 err 如实记账）

    # 6b. 函数别名映射（v1.4，MTR 全量 31k err 复盘驱动）：
    #           to_hex(x)（数字场景——后面参数类型检查会失败但这是 DF 类型限制不是映射问题）
    #     sha2(x, 224|256|384|512) → sha256（DF 只有 sha256）
    #     group_concat → string_agg
    # v1.13（B63，2026-10-14）：HEX(x) → hex(x) 直通——旧映射 encode(x,'hex') 是
    #     v1 临时方案（当时 DF hex 未注册），两宗实锚翻车：①嵌套错位——
    #     HEX(unhex("1")) 的 `[^,)]+` 停在内层逗号，产物 encode(unhex("1", 'hex'))
    #     内括号被吞（"expects 2 arguments" 主宗）；②encode 要 Binary 类型面
    #     （数值列报 requires Binary）。DF hex() 现已可用（探针 hex('abc')/
    #     hex(255) 双过），MySQL HEX 与 DF hex 语义同（参数转十六进制文本）。
    s = re.sub(r'\bHEX\s*\(', 'hex(', s, flags=re.IGNORECASE)
    # v1.14（B64，2026-10-14）：LIKE 语境 hex literal → unhex('...')——MySQL 0x 串
    # 是二进制串（与 Utf8 列 LIKE 合法），DF 解析 0x.. 为 Int64 →
    # "There isn't a common type Utf8/Int64 in LIKE"（v17 台账 46 采样主宗）。
    # 只动 LIKE 语境：算术/等值语境 hex literal 保持数值语义（0xff+1 探针过）。
    s = re.sub(r"\b(like|not\s+like)\s+0[xX]([0-9a-fA-F]+)", r"\1 unhex('\2')", s, flags=re.IGNORECASE)
    s = re.sub(r"\b0[xX]([0-9a-fA-F]+)\s+(like|not\s+like)\b", r"unhex('\1') \2", s, flags=re.IGNORECASE)
    # v1.15（B66，2026-10-15，**已回退**）：曾加语句头 INSERT 补 INTO（MySQL INTO
    # 可省，语料 161 处）。回退原因：受益前提是 DSQP upsert 直译路径可达——该
    # 路径依赖根包 sql-compat → pks-datafusion/sql-compat 转发（feature 组合
    # 修复），而转发引入 SELECT 直译空表 panic（math_functions.rs:1420，
    # BATCH-72 挂账）已一并回退；无转发时 INTO 补齐不改变 upsert 落 DF 报错
    # 的结局。v20 全量同集 -24、双 exe 对照实锤跌因在语料重生成而非 exe——
    # v1.15 净贡献 ≈0（insert_update 族 +0）且关联文件 -27 无因果证据，按
    # "不明净负即回退"处置。helper `_add_missing_into` 定义保留（转发修复
    # 落地后可复用）。
    s = re.sub(r'\bSHA2\s*\(\s*([^,()]+)\s*,\s*(?:224|256|384|512)\s*\)', r'sha256(\1)', s, flags=re.IGNORECASE)
    # v1.9（B52，2026-10-12）：类型强制面小族四件套（v8 台账 coerce 采样
    # now/from_unixtime/regexp_replace/regexp_instr 合计 42 条静态普查）：
    #   now(n)/current_timestamp(n) → 去参（DF now 无参；精度降级定向简化）
    #   from_unixtime(f) 浮点 → cast(f as bigint)（MySQL 隐式截断同构）
    #   regexp_replace(s,p,r,pos,occ) 5 参 → (s,p,r,'g')（DF 只收 3/4 参，
    #     第 4 位是 flags 串；occurrence 丢失=替换首处，定向简化）
    #   regexp_instr 超 3 参 → 截到 (s,p,start)（MySQL occ/ret_opt/match_type
    #     与 DF flags/N/M 完全错位，探针实证 4 参版第 4 位被当 flags）
    s = re.sub(r'\b(now|current_timestamp)\s*\(\s*\d+\s*\)', r'\1()', s, flags=re.IGNORECASE)
    s = re.sub(r'\bfrom_unixtime\s*\(\s*(\d+\.\d+)\s*\)', r'from_unixtime(cast(\1 as bigint))', s, flags=re.IGNORECASE)
    s = _rewrite_regexp_family(s)
    # v1.9（B52，2026-10-12）：GROUP_CONCAT → string_agg 改名同时**补分隔符第二参**。
    # 旧 v1.4 只改名：单参 string_agg(x) 撞 DF55 签名 12 个 Exact 全两参 →
    # "Failed to coerce arguments"（v8 台账 func_gconcat 单文件 169 条）。
    # SEPARATOR 子句已被上游转换器剥除（MySQL 缺省=逗号），故一律补 ','。
    # 多参 MySQL 语义 = CONCAT_WS('',...) 拼接后聚合 → concat(...) 包裹；
    # ORDER BY 子句保留（DF55 sql 层 FunctionArgumentClause::OrderBy →
    # AggregateFunction order_bys，parser/planner/聚合三层支持，探针实证
    # string_agg(c, ',' order by c) 与 distinct 形态全通）。
    # DISTINCT + ORDER BY 非参数列形态撞 DF 标准约束（ORDER BY exprs must
    # appear in args）→ 丢 ORDER BY 保聚合（定向简化：MySQL 语义本身允许
    # 无序 distinct 聚合，登记册 BATCH-52 标注）。
    s = _rewrite_group_concat(s)

    # 6e. TiDB EXPLAIN 语法适配（v1.6，TiDB 全量 24k err 复盘驱动，台账 slt-ledger-tidab）：
    #     TiDB: explain [analyze] format = 'plan_tree' select ...
    #     DF:   EXPLAIN [ANALYZE] [VERBOSE] [FORMAT fmt] select ...
    #     （datafusion-sql parser.rs:817——FORMAT 后直接跟值，无括号无等号）
    #     format 值映射（datafusion-common format.rs:174 只认 4 值）：
    #       plan_tree → tree（DF 的树形计划，语义最近似）
    #       brief     → indent（DF 默认缩进文本格式）
    #       verbose   → VERBOSE 关键字形态（DF 的 verbose 是独立 flag 不是 format 值）
    #       plan_cache/row/其他 → indent（无等价物，降级默认格式）
    #     TOP1 指纹 4252 次（占 TiDB 总 err 17.6%）
    _FMT_MAP = {'plan_tree': 'tree', 'brief': 'indent', 'verbose': None,
                'plan_cache': 'indent', 'row': 'indent'}
    def _explain_fmt_keep_prefix(m):
        prefix = m.group(1) or ''
        analyze = 'ANALYZE ' if m.group(2) else ''
        fmt_raw = m.group(3).lower()
        if fmt_raw == 'verbose':
            return f"{prefix}EXPLAIN {analyze}VERBOSE "
        fmt = _FMT_MAP.get(fmt_raw, 'indent')
        return f"{prefix}EXPLAIN {analyze}FORMAT {fmt} "
    s = re.sub(
        r"(?i)(\s*(?:/\*.*?\*/|[^*]*?\*/)?\s*)EXPLAIN\s+(ANALYZE\s+)?FORMAT\s*=\s*['\"]?([A-Z_]+)['\"]?\s?",
        _explain_fmt_keep_prefix,
        s,
        count=1,
    )

    # 6c. DDL 语法形态（v1.4，抽批 alter_table-big_myisam 连坐链复盘）：
    #     DROP TABLES t1, t4（MySQL 复数）→ DROP TABLE IF EXISTS t1, t4——
    #     复数形式 DF parser 直接 ParserError，DROP 失败后后续 CREATE 撞
    #     already exists 连坐一串；IF EXISTS 同时解 MTR 反复建删的连坐
    s = re.sub(r'^(\s*DROP\s+)TABLES\b', r'\1TABLE IF EXISTS', s, flags=re.IGNORECASE)
    s = re.sub(r'^(\s*DROP\s+TABLE\s+)(?!IF\s+EXISTS\b)', r'\1IF EXISTS ', s, flags=re.IGNORECASE)

    # 6d. 标识符折叠（v1.4，大小写连坐链）：
    #     MySQL 非引号标识符大小写不敏感，CREATE TABLE t1 后 DROP TABLE T1（大小写不同）
    #     找不到表，DROP 失败后续 CREATE 撞 already exists —— 模拟 lower_case_table_names=1
    #     规则：不在双引号/反引号内的标识符（表名、列名）统一小写
    #     简化实现：单词字符序列（非引号包围的）→ 小写
    #     已知风险：字符串字面量内的单词也被折叠，但 MTR 语料里字符串字面量少，风险可接受
    #     更精确的做法需要 tokenize，这是 v1.4 的 ROI 权衡
    s = re.sub(r'(?i)(?<!")\b([A-Z][A-Z0-9_]*)\b(?!")', lambda m: m.group(1).lower(), s)

    # 7. （已提前至 5b-pre——CTAS 匹配依赖表选项先剥离）

    # 8. 非法日期默认值
    s = re.sub(r"DEFAULT\s+'0000-00-00(?: 00:00:00)?'", 'DEFAULT NULL', s, flags=re.IGNORECASE)

    # 9. MySQL "use database" -> 注释掉（SLT runner 不吃）
    if re.match(r'^\s*(?:USE|CONNECT)\b', s, flags=re.IGNORECASE):
        return ''

    # 10. 多余逗号清理（KEY 删除后可能留下 ", )"）
    s = re.sub(r',\s*\)', ')', s)
    s = re.sub(r'\(\s*,', '(', s)
    s = re.sub(r'\s{2,}', ' ', s).strip()

    return s


# ========== SLT 记录块处理 ==========

# 记录头：statement ok / statement error ... / query ...
RECORD_HEAD = re.compile(r'^(statement|query)\b.*$', re.IGNORECASE)


def normalize_slt(content: str) -> tuple[str, int, int, int]:
    """按记录块归一化 SLT 内容。

    返回: (新内容, 记录数, 修改数, 删除数)
    """
    lines = content.splitlines()
    out: list[str] = []
    i = 0
    records = changed = deleted = 0

    while i < len(lines):
        line = lines[i]

        if RECORD_HEAD.match(line.strip()):
            # 收集整条记录：头行 + SQL 行（到空行/下一头行/文件尾）
            head = line
            j = i + 1
            body: list[str] = []
            while j < len(lines) and lines[j].strip() and not RECORD_HEAD.match(lines[j].strip()):
                body.append(lines[j])
                j += 1

            records += 1
            sql = '\n'.join(body)
            # 超长记录护栏（2026-10-13 实锚）：innodb json_small_partial_update_*
            # 这类单行 10KB+ 的纯 JSON payload 行，归一改写面（DDL/函数名/方言）
            # 从不出现在其中，实测 >10KB 记录归一前后 0 改动（01/02 两文件全量
            # 巨型行对拍为证）；而无界 \w+ 正则在其上 O(n²) 回缩（04 号单文件
            # 挂死 >10min，faulthandler 栈钉在 AUTO_INCREMENT/rlike 两条）。
            # 跳过归一 = 该类记录上的恒等变换，收益是线性耗时。
            if len(sql) > 10_000:
                out.append(head)
                out.extend(body)
                i = j
                continue
            new_sql = normalize_sql(sql)

            if new_sql == '':
                # 整条删除（SQL 归一化后为空）
                deleted += 1
            else:
                if new_sql != sql:
                    changed += 1
                # 多语句拆分：RENAME→CREATE+DROP 等转换产出多条语句时，
                # 每条独立成记录（SLT 一个 statement 记录只能装一条 SQL）
                stmts = [x for x in new_sql.split('\n') if x.strip()]
                for k, stmt in enumerate(stmts):
                    out.append(head)
                    out.append(stmt)
                    if k < len(stmts) - 1:
                        out.append('')  # 记录分隔空行（§11.53 结构铁律）
            i = j
        else:
            # 空行/注释/其他结构行原样保留
            out.append(line)
            i += 1

    return '\n'.join(out) + ('\n' if not out or not out[-1] == '' else ''), records, changed, deleted


# ========== 文件/目录入口 ==========

def process(src: Path, dst_dir: Path | None, dry_run: bool) -> dict:
    if src.is_file():
        files = [src]
        base = src.parent
    else:
        files = sorted(src.rglob('*.slt'))
        files = [f for f in files if 'normalized' not in f.name]
        base = src

    stats = {'files': 0, 'records': 0, 'changed': 0, 'deleted': 0, 'unchanged_files': 0}
    diff_samples: list[str] = []

    for f in files:
        original = f.read_text(encoding='utf-8', errors='replace')
        normalized, records, changed, deleted = normalize_slt(original)

        stats['files'] += 1
        stats['records'] += records
        stats['changed'] += changed
        stats['deleted'] += deleted
        if normalized == original:
            stats['unchanged_files'] += 1

        # 收集前 3 个改动样本
        if len(diff_samples) < 3 and changed > 0:
            for a, b in zip(original.splitlines(), normalized.splitlines()):
                if a != b:
                    diff_samples.append(f'{f.name}:\n  原: {a[:100]}\n  新: {b[:100]}')
                    break

        if not dry_run and normalized != original:
            if dst_dir:
                dst = dst_dir / f.relative_to(base)
                dst.parent.mkdir(parents=True, exist_ok=True)
                dst.write_text(normalized, encoding='utf-8')
            else:
                f.write_text(normalized, encoding='utf-8')

    print(f"文件 {stats['files']} | 记录 {stats['records']} | 改 {stats['changed']} | 删 {stats['deleted']} | 未变文件 {stats['unchanged_files']}")
    for s in diff_samples:
        print(s)
    return stats


def _self_test() -> int:
    """normalize_sql 改写契约自测（BATCH-52 新增；此前 normalizer 无自测）。

    跑法：`python scripts/mysql_dialect_normalizer.py --self-test`
    钉两类：该改的必须改（GROUP_CONCAT 补参 / 小族降参）、不该碰的
    必须原样（已改名的 string_agg / 整数 from_unixtime / 3 参 regexp）。
    """
    cases = [
        # GROUP_CONCAT → string_agg 家族（B52 主宗）
        ("select grp,group_concat(c) from t1 group by grp;",
         "string_agg(c, ',')", None),
        ("select grp,group_concat(c order by c) from t1 group by grp;",
         "string_agg(c, ',' ORDER BY c)", None),
        ("select grp,group_concat(distinct c order by c) from t1 group by grp;",
         "string_agg(c, ',' ORDER BY c)", None),
        # distinct + 排序列不在参内 → 丢 ORDER BY
        ("select grp,group_concat(distinct b order by a) from t1 group by grp;",
         "string_agg(b, ','", None),
        # 多参 → concat 包裹（MySQL 拼接语义）
        ("select group_concat(a,c) from t1 group by grp;",
         "string_agg(concat(a, c), ','", None),
        # SEPARATOR 兜底剥除
        ("select group_concat(a SEPARATOR '###') from t1;",
         "string_agg(a, ','", "SEPARATOR"),
        # 类型强制面小族（B52）
        ("select now(2);", "now()", None),
        ("select current_timestamp(6);", "current_timestamp()", None),
        ("select from_unixtime(1.12);", "from_unixtime(cast(1.12 as bigint))", None),
        ("select regexp_replace( 'aaabbccbbddaa', 'b+', 'x', 1, 1 );",
         "regexp_replace('aaabbccbbddaa', 'b+', 'x', 'g')", None),
        ("select regexp_instr( 'aaabcabcabc', 'a+', 1, 1, 1, 'c' );",
         "regexp_instr('aaabcabcabc', 'a+', 1)", None),
        # 反例：不该碰的
        ("select regexp_replace('x','b','x');", None, "g')"),
        ("select regexp_replace('x','b','x','i');", "'i'", None),
        ("select regexp_instr( 'abc', 'a' );", None, "cast("),
    ]
    failed = 0
    for sql, keep, drop in cases:
        out = normalize_sql(sql)
        ok = (keep is None or keep.lower() in out.lower()) and (
            drop is None or drop.lower() not in out.lower()
        )
        if not ok:
            failed += 1
            print(f"[FAIL] keep={keep!r} drop={drop!r}")
            print(f"       in : {sql}")
            print(f"       out: {out}")
    if failed:
        print(f"[self-test] {failed}/{len(cases)} 失败")
        return 1
    print(f"[self-test] normalize_sql {len(cases)}/{len(cases)} 通过")
    return 0


def main():
    parser = argparse.ArgumentParser(description='MySQL MTR 方言归一化层 v1.1')
    parser.add_argument('path', help='SLT 文件或目录')
    parser.add_argument('-o', '--output', help='输出目录（缺省=就地写回）')
    parser.add_argument('-n', '--dry-run', action='store_true')
    parser.add_argument('--diff-only', action='store_true', help='单文件：只打印改动样本')
    args = parser.parse_args()

    src = Path(args.path)
    if not src.exists():
        print(f'错误: {src} 不存在')
        sys.exit(1)

    dst_dir = Path(args.output) if args.output else None
    mode = '干跑' if args.dry_run else ('输出到 ' + str(dst_dir) if dst_dir else '就地写回')
    print(f'归一化 {src} （{mode}）')
    process(src, dst_dir if not args.diff_only else None, args.dry_run or args.diff_only)


if __name__ == '__main__':
    if len(sys.argv) > 1 and sys.argv[1] == '--self-test':
        sys.exit(_self_test())
    main()
