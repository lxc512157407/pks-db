# -*- coding: utf-8 -*-
"""SLT 长尾精细化分类器（plan61 P1.2，2026-10-08）。

上游：scripts/slt_err_mine_map.py（③⑤ 方法）把 mtr v5 的 17305 err 分成
22 域，其中「其他-未分类」5742（33.1%）是长尾主体，集中在
func_bitwise_ops / func_str / func_gconcat / func_time / user_lock /
locking_service / lead_lag / xml 等文件。

本脚本的增量 = 对长尾的三分法（能力差距口径，勿与引擎故障口径混）：
  A 可收编（函数/语法真缺口，有明确收编路径）
  B 合理拒绝（MySQL 专有且与 PKS 定位不符——诚实拒绝资产，勿当缺口）
  C 语料/环境摩擦（performance_schema 等 MySQL 专有库、锁服务等运维面）

口径继承父脚本：entries 每文件上限 50（有偏样本），全量数以
kind_counts.stmt_error 为准；本脚本按已录分布外推并在输出注明。
用法：py scripts/slt_err_tail_classify.py [ledger.json]
"""
import json, re, collections, sys, io

sys.stdout = io.TextIOWrapper(sys.stdout.buffer, encoding='utf-8')
LEDGER = sys.argv[1] if len(sys.argv) > 1 else 'target/slt-ledger-mtr-baseline-v5/slt-ledger-latest.json'
d = json.load(open(LEDGER, encoding='utf-8'))
ents = [e for e in d['entries'] if e['kind'] == 'stmt_error']

# ── 长尾域规则（按优先级；detail/SQL 双源）────────────────────────────────
# 返回 (域, 分类[ABC], 收编路径注记)
def tail_classify(e):
    det = e.get('detail') or ''
    sql = e.get('sql') or ''
    text = det + ' ||| ' + sql
    # C: performance_schema 专有库（MySQL 运维观测 schema，无对应物）
    if 'performance_schema' in text.lower():
        return ('perf_schema-运维观测库', 'C', 'MySQL 专有运维库；PKS 观测走 pks-obs/metrics，不收编')
    # B: 锁服务函数族（get_lock/release_lock/is_free_lock/is_used_lock）
    if re.search(r"Invalid function '(get_lock|release_lock|is_free_lock|is_used_lock)'", text, re.I):
        return ('锁服务函数族', 'B', 'MySQL 应用级命名锁；PKS 锁模型=表2PL+事务，不收编')
    # B: MySQL 专有日期/时间函数（to_days/from_days/period_add/period_diff/…）
    if re.search(r"Invalid function '(to_days|from_days|period_add|period_diff|last_day|makedate|sec_to_time|time_to_sec|adddate|subdate|datediff|timestampdiff|'"
                 r'timestampadd|weekday|weekofyear|dayofyear|quarter|microsecond|utc_date|utc_time|utc_timestamp|sysdate|now\(\))\'', text, re.I):
        return ('MySQL日期函数缺口', 'A', 'sql-compat date_functions 域可逐函数收编')
    # B: 其他 Invalid function 未点名族（先归桶，点名在 A 细化）
    m = re.search(r"Invalid function '([a-z_0-9]+)'", text, re.I)
    if m:
        fn = m.group(1).lower()
        mysql_only = {'ord', 'found_rows', 'row_count', 'connection_id', 'current_user()', 'session_user',
                      'system_user', 'version()', 'database()', 'schema()', 'user()', 'charset', 'collation',
                      'coercibility', 'weight_string', 'convert_tz', 'bury_db', 'master_pos_wait',
                      'source_pos_wait', 'gtid_subset', 'gtid_subtract', 'wait_for_executed_gtid_set',
                      'compress', 'uncompress', 'uncompressed_length', 'random_bytes', 'validate_password_strength',
                      '趣'}
        time_funcs = {'to_days', 'from_days', 'period_add', 'period_diff', 'last_day', 'makedate'}
        if fn in time_funcs:
            return ('MySQL日期函数缺口', 'A', 'sql-compat date_functions 域可逐函数收编')
        if fn in mysql_only:
            return ('MySQL专有函数-会话/元数据', 'B', '会话元数据函数；PKS 语义面不同，不收编')
        return ('未点名Invalid function', 'A', '按点名逐函数过白名单（sql-compat math_functions 同款模式）')
    # A: 位运算/BINARY 类型（func_bitwise_ops.slt 主体）
    if 'BitwiseNot' in det or 'Unsupported SQL type BINARY' in det or re.search(r'bitwise', det, re.I):
        return ('位运算/BINARY类型', 'A', 'V3 typed 位运算接线（pks-sql-compat bit ops 域）')
    # A: string_agg/GROUP_CONCAT 强制
    if 'string_agg' in det and 'coerce' in det:
        return ('string_agg类型强制', 'A', '聚合函数签名对齐（Utf8→分隔符参数）')
    # A: 窗口函数 RESPECT NULLS / IGNORE NULLS 子句
    if 'Window Function' in det and 'Literal types' in det:
        return ('窗口函数-RESPECT/IGNORE NULLS', 'A', 'DF 窗口子句接线')
    # A: XML 函数族（xml.slt）
    if re.search(r"Invalid function '(extractvalue|updatexml|load_file)'", text, re.I) or re.search(r"<[a-z]+>|xml", sql, re.I):
        return ('XML函数族', 'B', 'MySQL XML 扩展函数；PKS 无 XML 定位，不收编')
    # A: explain 语句（plan 输出格式对不上）
    if sql.strip().lower().startswith('explain'):
        return ('EXPLAIN形态差异', 'B', 'EXPLAIN 输出格式是展示面不是语义面（v1.2 边界）')
    # ── 二轮规则（3521 残余形态，2026-10-08 二轮探针）────────────────────
    # C: 事务上下文摩擦（SLT 语句无事务 runner 上下文 / 锁竞争超时）
    if 'transaction_id must not be empty' in det or 'timed out waiting for table write lock' in det:
        return ('事务上下文摩擦-runner', 'C', 'SLT 语句缺事务上下文/锁竞争超时；runner threading 议题非引擎缺口')
    # A: 位运算类型推断失败（DF 侧 bitwise common type）
    if 'bitwise operation' in det and 'Cannot infer common type' in det:
        return ('位运算-BIT类型推断', 'A', '位运算类型强制接线（同 V3 bit ops 域）')
    # C: CALL 程序未注册（procedural 浅层实现的已知边界）
    if ("procedure '" in det and 'is not registered' in det) or 'Unsupported SQL statement: CALL' in det:
        return ('存储过程-CALL浅层', 'C', 'G-09 已知边界：CALL 注册制；语料假设全量过程存在')
    # B: 字符串主键（Item2 域——引擎 i64 PK 约束的诚实拒绝面）
    if 'primary key column type Utf' in det:
        return ('字符串主键-Item2域', 'B', 'engine key: i64 约束（门② 2.3% 判不扩 trait）；MySQL 语料 varchar PK 摩擦')
    # A: 时间字面量解析
    if 'Error parsing timestamp from' in det:
        return ('时间字面量解析', 'A', 'temporal literal 形态补全（temporal_literal.slt）')
    # B: 正则方言（MySQL PCRE 子集 vs Rust regex）
    if 'Regular expression did not compile' in det:
        return ('正则方言差异', 'B', 'MySQL PCRE 语法子集；Rust regex crate 不支持回头等——诚实拒绝面')
    # A: INSERT ... ON DUPLICATE KEY UPDATE
    if 'Insert-on clause not supported' in det:
        return ('INSERT..ON DUPLICATE', 'A', 'INSERT ON DUPLICATE KEY UPDATE 语法接线（upsert 已有双语义）')
    # A: UPDATE..FROM/JOIN 形态
    if det.startswith('UPDATE operation on table'):
        return ('UPDATE..FROM/JOIN', 'A', 'UPDATE 多表形态接线')
    # B: FK 约束失败（值域摩擦——语料数据与约束声明不匹配）
    if 'FOREIGN KEY constraint' in det and 'failed' in det:
        return ('FK约束-语料值域', 'B', 'FK enforcement 已实现；失败=语料数据与约束不匹配（固有摩擦）')
    # A: 通用 ast 节点不支持（非 Prefixed）
    if 'Unsupported ast node in sqltorel' in det:
        return ('sqltorel-ast节点缺口', 'A', 'DF planner 节点逐个接线（按点名）')
    # A: 物理计划不支持
    if 'Physical plan does not support' in det:
        return ('物理计划-算子缺口', 'A', 'DF 物理算子逐个接线（按点名）')
    # A: SQL 类型 SIGNED 等 typed 缺口
    if 'Unsupported SQL type' in det:
        return ('SQL类型-SIGNED等', 'A', 'typed 列类型逐个接线')
    # A: cast 失败（字符串→Decimal 等）
    if 'Cast error' in det:
        return ('cast-字面量转换', 'A', 'cast 形态补全（cast.slt）')
    # 未命中长尾规则：透传父分类（不属于长尾增量）
    return (None, None, None)

by_domain = collections.Counter()
by_class = collections.Counter()
notes = {}
file_domain = collections.defaultdict(collections.Counter)
tail_n = 0
for e in ents:
    dom, cls, note = tail_classify(e)
    if dom is None:
        continue
    tail_n += 1
    by_domain[dom] += 1
    by_class[cls] += 1
    notes[dom] = (cls, note)
    file_domain[dom][e['file']] += 1

print(f'== 长尾精细化分类（entries {tail_n}，全量口径以 kind_counts 外推）==')
print('-- 域分布（含分类）--')
for dom, n in by_domain.most_common():
    cls, note = notes[dom]
    top_files = ', '.join(f'{f}({c})' for f, c in file_domain[dom].most_common(3))
    print(f'{cls} {n:5d}  {dom}')
    print(f'        注记: {note}')
    print(f'        主文件: {top_files}')
print('-- 三分法汇总 --')
labels = {'A': 'A 可收编（真缺口）', 'B': 'B 合理拒绝（定位不符）', 'C': 'C 语料/环境摩擦'}
for cls in 'ABC':
    print(f'  {labels[cls]}: {by_class[cls]}')
