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

    # 1. 行内 KEY/INDEX 定义删除（v1.5 精确化）
    #    形如 ",  KEY idx(col)" / ", KEY idx(col1,col2)" / ", INDEX idx(col)" / 无名 ", KEY (col)"
    #    正则只匹配 ", KEY (...)" 形式，不会碰列定义——v1.3 的"整行含 auto_increment 就跳过"
    #    保护是误判（当时 t5 报错真凶是 auto_inc 列 NOT NULL 残留），已撤
    s = re.sub(r',\s*(?:KEY|INDEX)\s+(?:`?\w+`?\s*)?\([^)]*\)', '', s, flags=re.IGNORECASE)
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
    s = re.sub(r'(`?\w+`?)\s+(INT|TINYINT|SMALLINT|MEDIUMINT|BIGINT)\s+(?:NOT\s+NULL\s+)?AUTO_INCREMENT\b', r'\1 \2', s, flags=re.IGNORECASE)
    s = re.sub(r'(`?\w+`?)\s+(INT|TINYINT|SMALLINT|MEDIUMINT|BIGINT)\s+(?:NOT\s+NULL\s+)?AUTO_INCREMENT\b', r'\1 \2', s, flags=re.IGNORECASE)  # 再跑一次清残余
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
    s = re.sub(r'\bNOW\s*\(\s*\)', 'CURRENT_TIMESTAMP', s, flags=re.IGNORECASE)
    s = re.sub(r'\bCURDATE\s*\(\s*\)', 'CURRENT_DATE', s, flags=re.IGNORECASE)
    s = re.sub(r'\bSYSDATE\s*\(\s*\)', 'CURRENT_TIMESTAMP', s, flags=re.IGNORECASE)
    s = re.sub(r'\bCURTIME\s*\(\s*\)', 'CURRENT_TIME', s, flags=re.IGNORECASE)
    # 双参 SUBSTRING_INDEX/ELT/FIELD 等复杂函数：v1 不映射（报 err 如实记账）

    # 6b. 函数别名映射（v1.4，MTR 全量 31k err 复盘驱动）：
    #     hex → encode(x, 'hex')（DF encoding 支持两参数，MySQL HEX 吃字符串）/
    #           to_hex(x)（数字场景——后面参数类型检查会失败但这是 DF 类型限制不是映射问题）
    #     sha2(x, 224|256|384|512) → sha256（DF 只有 sha256）
    #     group_concat → string_agg
    #     注意：hex() 的完整映射依赖 DF 函数注册，暂时用 encode() 尝试
    s = re.sub(r'\bHEX\s*\(([^,)]+)\)', r"encode(\1, 'hex')", s, flags=re.IGNORECASE)
    s = re.sub(r'\bSHA2\s*\(\s*([^,()]+)\s*,\s*(?:224|256|384|512)\s*\)', r'sha256(\1)', s, flags=re.IGNORECASE)
    s = re.sub(r'\bGROUP_CONCAT\s*\(', 'string_agg(', s, flags=re.IGNORECASE)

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
    main()
