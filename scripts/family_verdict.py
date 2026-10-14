#!/usr/bin/env python3
"""B61 预研通用版：v6b 各失败族 SQLite 实跑三态判定。

用法：python scripts/family_verdict.py <family>
  family ∈ having|select-gb|subquery|proj-unique|schema-ambig|div-zero|mismatch

对每族条目：解析 .test → 写语句前缀重放进真 SQLite → 实跑目标查询 →
与语料 pinned 期望对拍（三口径）：
  - folded pinned（"N values hashing to X"）：row_list_hash 精确口径
  - plain pinned：渲染 cell 多重集对拍（必要非充分，预研口径）
  - empty pinned（---- 后无内容行）：行数 0 对拍
输出每族统计 + 不一致明细，供登记册引用。
"""
import re
import sqlite3
import sys
import hashlib
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent / 'scripts'))
from review_mismatch_v3 import parse_file, row_list_hash, render_cell, norm_line, CORPUS


def nosort_hash(rows):
    """nosort 声明口径：行原序、行内列序，逐值 norm_line+\\n → MD5（select1.test
    全域 pinned 折叠 hash 即此口径，2026-10-14 实锚 select1:634）。"""
    h = hashlib.md5()
    for r in rows:
        for v in r:
            h.update((norm_line(render_cell(v)) + '\n').encode())
    return h.hexdigest()

FAMILIES = {
    'having':       ('query_exec_error', r'HAVING must be in GROUP BY'),
    'select-gb':    ('query_exec_error', r'SELECT must be in GROUP BY'),
    'subquery':     ('query_exec_error', r'Physical plan does not support logical expression ScalarSubquery'),
    'proj-unique':  ('query_exec_error', r'Projections require unique expression names'),
    'schema-ambig': ('query_exec_error', r'qualified field name'),
    'div-zero':     ('query_exec_error', r'Divide by zero'),
    'mismatch':     ('result_mismatch',  None),
}


def load_entries():
    ents = []
    for n in range(7):
        lp = Path(f'F:/datachain/pks-db/target/slt-ledger-v6b-sqlite-chunk{n:02d}/slt-ledger-latest.json')
        import json
        j = json.loads(lp.read_text(encoding='utf-8'))
        ents.extend(j['entries'])
    return ents


def pinned_state(expected):
    """→ (kind, n_or_hash)：folded=('fold', hash) / plain=('plain', 行数) / empty=('empty', 0)"""
    if not expected:
        return ('empty', 0)
    if len(expected) == 1 and re.fullmatch(r'\d+ values hashing to [0-9a-f]{32}', expected[0].strip()):
        m = re.fullmatch(r'(\d+) values hashing to ([0-9a-f]{32})', expected[0].strip())
        return ('fold', int(m.group(1)), m.group(2))
    lines = [s.strip() for s in expected if s.strip()]
    return ('plain', lines)


def main():
    fam = sys.argv[1]
    kind, pat = FAMILIES[fam]
    all_ents = load_entries()
    if pat:
        ents = [e for e in all_ents if e.get('kind') == kind and re.search(pat, e.get('detail', ''))]
    else:
        ents = [e for e in all_ents if e.get('kind') == kind]
    print(f'族 {fam}: {len(ents)} 条')

    cache = {}
    stats = {'sqlite_ok_match': [], 'sqlite_ok_diff': [], 'sqlite_err': [], 'replay_fail': []}
    for e in ents:
        f, ln = e['file'], int(e['line'])
        if f not in cache:
            p = CORPUS / f
            cache[f] = parse_file(p) if p.exists() else None
        if cache[f] is None:
            stats['replay_fail'].append((f, ln, 'no-file'))
            continue
        writes, queries = cache[f]
        if ln not in queries:
            stats['replay_fail'].append((f, ln, 'no-query'))
            continue
        sql, expected, skip = queries[ln]
        if skip:
            stats['replay_fail'].append((f, ln, 'cond-skip'))
            continue
        con = sqlite3.connect(':memory:')
        try:
            for wln, wsql in writes:
                if wln >= ln:
                    break
                try:
                    con.execute(wsql)
                except Exception:
                    pass
            rows = con.execute(sql).fetchall()
        except Exception as ex:
            stats['sqlite_err'].append((f, ln, str(ex)[:80]))
            continue
        finally:
            con.close()
        # 对拍（folded 分支按 query 声明的排序模式选口径：nosort=原序 / 其他=rowsort 行序）
        ps = pinned_state(expected)
        if ps[0] == 'fold':
            decl_lines = (CORPUS / f).read_text(encoding='utf-8', errors='replace').splitlines()
            decl = decl_lines[ln - 1].split()
            mode = decl[2] if len(decl) > 2 else 'nosort'
            sq_hash = nosort_hash(rows) if mode == 'nosort' else row_list_hash(rows)
            if sq_hash == ps[2]:
                stats['sqlite_ok_match'].append((f, ln))
            else:
                stats['sqlite_ok_diff'].append((f, ln, f'fold hash {sq_hash[:10]} != {ps[2][:10]} (mode={mode})'))
        elif ps[0] == 'empty':
            if len(rows) == 0:
                stats['sqlite_ok_match'].append((f, ln))
            else:
                stats['sqlite_ok_diff'].append((f, ln, f'sqlite {len(rows)} 行 vs pinned 空'))
        else:  # plain：cell 多重集对拍
            got = sorted(norm_line(render_cell(v)) for r in rows for v in r)
            want = sorted(norm_line(w) for w in ps[1])
            if got == want:
                stats['sqlite_ok_match'].append((f, ln))
            else:
                stats['sqlite_ok_diff'].append((f, ln, f'cell 多重集差：got[:5]={got[:5]} want[:5]={want[:5]}'))

    print(f"  sqlite_ok 且与 pinned 全等: {len(stats['sqlite_ok_match'])}")
    print(f"  sqlite_ok 但与 pinned 不等: {len(stats['sqlite_ok_diff'])}")
    print(f"  SQLite 同报错            : {len(stats['sqlite_err'])}")
    print(f"  replay_fail              : {len(stats['replay_fail'])}")
    for s in stats['sqlite_ok_diff'][:8]:
        print('  !!', s)
    for s in stats['sqlite_err'][:5]:
        print('  xx', s)
    for s in stats['replay_fail'][:5]:
        print('  ??', s)


if __name__ == '__main__':
    main()
