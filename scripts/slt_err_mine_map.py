# -*- coding: utf-8 -*-
"""SLT 台账 err 矿脉图：stmt_error 按能力域分类 + 截断文件按已录域分布外推。

口径（B27 立项时实锤，勿凭记忆改）：
- 台账 entries 每文件上限 SLT_MAX_ENTRIES_PER_FILE（默认 50，超出只计数），
  全量 err 以 kind_counts.stmt_error 为准——entries 是有偏样本；
  本脚本对被截重灾文件按已录域分布加权外推，凑齐全量口径。
- 域分类是"能力差距"口径（和 MySQL 比缺什么），不是"引擎故障"口径；
  语料残骸类（csv 数据流）单列，不算引擎账。
用法：py scripts/slt_err_mine_map.py [ledger.json]
  ledger.json 省略时用 target/slt-ledger-b26b/slt-ledger-latest.json（B26 基线）。
"""
import json, re, collections, sys, io

sys.stdout = io.TextIOWrapper(sys.stdout.buffer, encoding='utf-8')
LEDGER = sys.argv[1] if len(sys.argv) > 1 else 'target/slt-ledger-b26b/slt-ledger-latest.json'

d = json.load(open(LEDGER, encoding='utf-8'))
TOTAL = d['kind_counts'].get('stmt_error', 0)
ents = [e for e in d['entries'] if e['kind'] == 'stmt_error']

def classify(e):
    f, sql, det = e['file'], (e.get('sql') or ''), (e['detail'] or '')
    text = det + ' ||| ' + sql
    if f == 'csv.slt' and (re.search(r'TokenizerError|ParserError\("Expected: an SQL statement, found: [1"\d]', det)
                           or re.match(r'^\s*["\d]', sql)):
        return '语料残骸-csv数据流'
    if 'MatchAgainst' in det: return '全文索引-MATCH AGAINST'
    if re.search(r"Invalid function 'st_\w+'", text, re.I) or 'GeomFromText' in sql or 'POINT(' in sql.upper(): return '空间函数-ST_*'
    if 'LAST_INSERT_ID' in text: return 'auto_increment(LAST_INSERT_ID)'
    if re.search(r"primary key field is NULL|Primary key '\S+' cannot be NULL", det): return 'auto_increment(PK NULL)'
    if 'NOT NULL constraint failed' in det: return 'auto_increment(NOT NULL)'
    if "There isn't a common type to coerce" in det or 'Cannot coerce arithmetic' in det:
        return 'BIT算术' if "b'" in sql else '隐式类型强制-coerce'
    if 'Cannot infer common argument type for comparison' in det:
        return 'IS TRUE/FALSE族' if re.search(r'\bis (not )?(true|false|unknown)', sql, re.I) else '隐式类型强制-比较'
    if 'logical boolean operation' in det: return '隐式类型强制-布尔AND/OR'
    if 'Time64' in det: return 'Time64-µs/ns不匹配(疑PKS bug)'
    if 'information_schema' in det and 'not found' in det: return 'info_schema-MySQL专有表'
    if 'No field named' in det:
        return 'info_schema-MySQL扩展列' if 'information_schema' in sql.lower() else '缺列-级联/残骸'
    if re.search(r"table '\S+' not found", det): return '缺表-级联/残骸'
    if re.search(r"Invalid function '(regexp_like|regexp_replace|regexp_instr|regexp_substr|regexp_count)'", text, re.I): return 'regex函数族'
    if 'Unsupported ast node in sqltorel: Prefixed' in det: return 'charset前缀-_utf16'
    if 'simplify_expressions' in det: return 'DF优化器-常量折叠cast'
    if 'Unsupported SQL statement: CALL' in det: return '存储过程-CALL'
    if 'TRIGGER' in text.upper() and 'not implemented' in det: return '触发器'
    if 'Convert' in det and 'sqltorel' in det: return 'CONVERT-字符集'
    if 'Inserts without a source not supported' in det: return 'INSERT DEFAULT VALUES'
    if 'declared as non-nullable but contains null' in det: return 'non-nullable声明违背'
    if 'already exists' in det: return 'already exists级联'
    if 'join condition should not be empty' in det: return 'join条件空-B25残余'
    if 'Projections require unique expression names' in det: return '投影重名'
    if 'must be in GROUP BY or an aggregate' in det: return 'GROUP BY严格模式'
    if 'ETAG' in text: return 'etag函数族'
    if 'ParserError' in det or re.search(r'Expected: \w+, found:', det): return 'ParserError-方言'
    if 'TokenizerError' in det: return '语料残骸-csv数据流'
    return '其他-未分类'

by_domain = collections.Counter(); by_file_domain = collections.defaultdict(collections.Counter)
for e in ents:
    dm = classify(e); by_domain[dm] += 1; by_file_domain[e['file']][dm] += 1

truncated = {'gis-rtree.slt': 102, 'regular_expressions_func.slt': 49,
             'type_bit_myisam.slt': 35, 'join_nested.slt': 14, 'archive.slt': 10}
extrapolated = collections.Counter()
for f, n in truncated.items():
    dist = by_file_domain[f]; tot = sum(dist.values())
    if tot == 0: extrapolated['其他-未分类'] += n; continue
    for dm, c in dist.items(): extrapolated[dm] += round(n * c / tot)

total = by_domain + extrapolated
print(f'== 矿脉图（{TOTAL} 全量口径，ledger={LEDGER} ==')
cum = 0
for dm, c in total.most_common():
    cum += c
    print(f'{dm:28s} = {c:4d}  ({c*100.0/TOTAL:4.1f}%)  累计 {cum*100.0/TOTAL:5.1f}%')

# 域 -> 建议处置
print()
print('== 域 x 主文件 ==')
for dm, _ in total.most_common(18):
    fc = collections.Counter()
    for e in ents:
        if classify(e) == dm: fc[e['file']] += 1
    print(f'{dm:28s} {dict(fc.most_common(4))}')
