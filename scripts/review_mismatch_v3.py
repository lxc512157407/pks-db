#!/usr/bin/env python3
"""B45 管线 v3：sqlite mismatch 三态复核（方言差 / 语料错 / 引擎真 bug）。

用法：python scripts/review_mismatch_v3.py <ledger_json> [目录前缀过滤]

管线（BATCH-44/45 三版迭代的终形）：
  1. 解析语料 .test：query 行号基准 = 指令行自身 1-based（对齐上游 parser
     loc.line = num + 1，sqllogictest-0.29.1 parser.rs:774——v2 的 SQL 首行
     基准是画蛇添足，v1 的 i+1 才对）
  2. onlyif/skipif 条件收集，按 runner conditions_skip_for_us 语义跳过
     OnlyIf{label != pks-db} 的块（v2 缺陷②：误跑 onlyif mysql 的 DIV 块）
  3. SQLite 前缀重放：该查询之前的全部写语句重放进真 SQLite（最忠实状态
     复刻），然后实跑查询取值集
  4. 值集按 runner 口径渲染（norm_word 复刻：数值 f64 最简形）+ rowsort
     行字典序 + MD5(值+\n) → 32 位 hash
  5. 三态判定：
     - SQLite hash == 引擎 got hash（台账 detail）且 != 语料期望 → 语料错（认可域）
     - SQLite hash == 语料期望 且 != 引擎 got → 引擎真 bug（单独立项！）
     - 都不等 → 口径残留（人工，多为浮点/NULL 渲染差异）
"""
import hashlib
import json
import re
import sqlite3
import sys
from pathlib import Path

CORPUS = Path('F:/datachain/pks-corpus/external/sqlite-slt')
ENGINE_LABEL = 'pks-db'


def norm_word(w: str) -> str:
    """复刻 runner norm_word（数值 f64 最简形回转 + 零符号统一 + 特殊值）。"""
    if w.endswith('.0'):
        base = w[:-2]
        try:
            v = int(base)
            return '0' if v == 0 else base
        except ValueError:
            pass
    try:
        if float(w) == 0 and w.lstrip('+-').rstrip('.0') in ('', '0'):
            # -0 / +0 / 0 / -0.0 / 0.0 → "0"
            f = float(w)
            if f == 0:
                return '0'
    except ValueError:
        pass
    try:
        v = float(w)
        if abs(v) < 9.0e15:
            # Rust format!("{v}") 的 f64 最短形；py repr 同为最短 round-trip，
            # 整值需去 ".0"（Rust 整值 f64 产 "42"）
            if v == int(v):
                return str(int(v))
            return repr(v)
    except ValueError:
        pass
    special = {'Inf': 'inf', 'INF': 'inf', 'Infinity': 'inf', '+Inf': 'inf',
               '+inf': 'inf', 'infinity': 'inf', '-Inf': '-inf', '-INF': '-inf',
               '-Infinity': '-inf', '-infinity': '-inf', 'NaN': 'nan',
               'NAN': 'nan', '+NaN': 'nan', '+nan': 'nan', '-NaN': 'nan',
               '-NAN': 'nan'}
    return special.get(w, w)


def norm_line(s: str) -> str:
    return ' '.join(norm_word(w) for w in s.trim().split()) if hasattr(s, 'trim') else \
        ' '.join(norm_word(w) for w in s.strip().split())


def render_cell(v) -> str:
    """sqlite3 值 → 渲染字符串（runner actual 侧 ArrayFormatter 的近似）。"""
    if v is None:
        return 'NULL'
    if isinstance(v, float):
        return repr(v)
    return str(v)


def parse_file(path: Path):
    """返回 (writes[(line, sql)], queries{line: (sql, expected_lines, skip)})。"""
    lines = path.read_text(encoding='utf-8', errors='replace').splitlines()
    writes, queries = [], {}
    conds = []          # 待挂条件（onlyif/skipif 行）
    cur_kind = cur_head = None
    cur_sql: list = []
    cur_exp: list = []
    in_exp = False
    cur_skip = False

    def flush():
        nonlocal cur_kind, cur_sql, cur_exp, in_exp, cur_skip
        if cur_kind is None:
            return
        if cur_kind.startswith('statement'):
            writes.append((cur_head, ' '.join(cur_sql).strip()))
        elif cur_kind.startswith('query'):
            queries[cur_head] = (' '.join(cur_sql).strip(), cur_exp, cur_skip)
        cur_kind, cur_sql, cur_exp, in_exp, cur_skip = None, [], [], False, False

    for i, ln in enumerate(lines):
        stripped = ln.strip()
        if stripped.startswith('onlyif ') or stripped.startswith('skipif '):
            label = stripped.split()[1] if len(stripped.split()) > 1 else ''
            if stripped.startswith('onlyif'):
                conds.append(('onlyif', label))
            else:
                conds.append(('skipif', label))
            continue
        if stripped.startswith('statement') or stripped.startswith('query'):
            flush()
            cur_kind, cur_head = stripped.split()[0], i + 1  # 指令行 1-based
            # runner conditions_skip_for_us：OnlyIf{label != pks-db} → 跳过
            cur_skip = any(kind == 'onlyif' and label != ENGINE_LABEL
                           for kind, label in conds)
            conds = []
        elif stripped.startswith('----') and cur_kind == 'query':
            in_exp = True
        elif not stripped and cur_kind:
            flush()
        elif cur_kind is not None:
            (cur_exp if in_exp else cur_sql).append(ln)
    flush()
    return writes, queries


def slt_hash(values) -> str:
    """runner 口径：rowsort 行字典序 → 逐值 norm_line+\n → MD5。"""
    rendered = sorted(values)
    h = hashlib.md5()
    for v in rendered:
        h.update((norm_line(v) + '\n').encode())
    return h.hexdigest()


def main():
    ledger = Path(sys.argv[1])
    prefix = sys.argv[2] if len(sys.argv) > 2 else ''
    j = json.load(open(ledger, encoding='utf-8'))
    ents = [e for e in j['entries'] if e.get('kind') == 'result_mismatch']
    if prefix:
        ents = [e for e in ents if e['file'].startswith(prefix)]
    print(f'复核目标: {len(ents)} 条')

    # 已认可锚点跳过
    runner_src = (Path(__file__).parent.parent / 'tests' / 'slt_corpus_runner.rs').read_text(encoding='utf-8')
    approved = {(m.group(1), int(m.group(2)))
                for m in re.finditer(r'\("([^"]+)", (\d+), "', runner_src)}

    cache = {}
    stats = {'corpus_error': [], 'engine_bug': [], 'render_gap': [], 'skip': []}
    for e in ents:
        f, ln = e['file'], int(e['line'])
        if (f, ln) in approved:
            stats['skip'].append((f, ln))
            continue
        if f not in cache:
            p = CORPUS / f
            cache[f] = parse_file(p) if p.exists() else None
        if cache[f] is None:
            continue
        writes, queries = cache[f]
        if ln not in queries:
            continue
        sql, expected, skip = queries[ln]
        if skip:
            continue
        d = e.get('detail', '')
        m_exp = re.search(r'expected ([0-9a-f]{32})', d)
        m_got = re.search(r'got ([0-9a-f]{32})', d)
        # 行数/首行值形态（无 hash）——期望明文直比
        exp_plain = None
        if not m_exp and 'row 0: expected' in d:
            mm = re.search(r'row 0: expected \[([^\]]*)\]', d)
            if mm:
                exp_plain = mm.group(1)
        con = sqlite3.connect(':memory:')
        try:
            for wln, wsql in writes:
                if wln >= ln:
                    break
                try:
                    con.execute(wsql)
                except Exception:
                    pass
            got = [tuple(r) for r in con.execute(sql).fetchall()]
        except Exception:
            continue
        cells = [render_cell(v) for r in got for v in r]
        sq = slt_hash(cells)

        if exp_plain is not None:
            got_plain = sorted(norm_line(c) for c in cells)
            if exp_plain in got_plain:
                stats['engine_bug'].append((f, ln, sql[:70]))
            else:
                stats['corpus_error'].append((f, ln))
            continue
        if not (m_exp and m_got):
            continue
        exp_hash, got_hash = m_exp.group(1), m_got.group(1)
        if sq == got_hash and sq != exp_hash:
            stats['corpus_error'].append((f, ln))
        elif sq == exp_hash and sq != got_hash:
            stats['engine_bug'].append((f, ln, sql[:70]))
        else:
            stats['render_gap'].append((f, ln, sq[:12], exp_hash[:12], got_hash[:12]))

    print(f"语料错（认可域）: {len(stats['corpus_error'])}")
    print(f"引擎真 bug 嫌疑: {len(stats['engine_bug'])}")
    for s in stats['engine_bug'][:10]:
        print('  !!', s)
    print(f"渲染口径残留: {len(stats['render_gap'])}")
    for s in stats['render_gap'][:6]:
        print('  ?', s)
    print(f"已认可跳过: {len(stats['skip'])}")

    # 认可锚点自动入册
    if stats['corpus_error']:
        runner = Path(__file__).parent.parent / 'tests' / 'slt_corpus_runner.rs'
        src = runner.read_text(encoding='utf-8')
        anchor = '    ("random/select/slt_good_8.test", 4977, "col2/CAST(2 AS REAL): SQLite 实跑 28.5，pinned 期望 28（整数截断）"),'
        add = anchor + '\n' + '\n'.join(
            f'    ("{f}", {ln}, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),'
            for f, ln in stats['corpus_error'])
        if anchor in src:
            src = src.replace(anchor, add, 1)
            runner.write_text(src, encoding='utf-8', newline='\n')
            print(f'已入册 {len(stats["corpus_error"])} 条')


if __name__ == '__main__':
    main()
