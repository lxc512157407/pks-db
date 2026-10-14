#!/usr/bin/env python3
"""B61 预研第二步：HAVING 族 sqlite_ok 390 条的输出形态分析。

样例初判（5/5 全 0 行）：SQLite 对非分组列 HAVING 放行，且这些谓词多数
恒假（含 NULL 比较）→ 输出空集 = 语料 pinned 期望也应是空 → 引擎修复后
对拍预期"全空对全空"。本脚本全量验证：
  1. 每条的 SQLite 输出行数分布（0 行 / 非 0 行）
  2. 非 0 行的条目：语料 pinned 期望值是什么（有期望可比对才能确认修复
     后能 pass；pinned 也是空 → 全空对全空成立）
"""
import sys, sqlite3
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent / 'scripts'))
from review_mismatch_v3 import parse_file, CORPUS

def main():
    tsv = Path('F:/datachain/pks-db/target/v6b_having_sqlite_ok.tsv')
    targets = []
    for ln in tsv.read_text(encoding='utf-8').splitlines():
        if '\t' not in ln:
            continue
        f, l = ln.split('\t')
        targets.append((f, int(l)))
    print(f'目标: {len(targets)} 条')

    cache = {}
    rowdist = {}
    nonzero = []      # (file, line, rows, pinned_first_line)
    pinned_empty = pinned_nonempty = pinned_none = 0
    for f, ln in targets:
        if f not in cache:
            p = CORPUS / f
            cache[f] = parse_file(p) if p.exists() else None
        if cache[f] is None:
            continue
        writes, queries = cache[f]
        if ln not in queries:
            continue
        sql, expected, skip = queries[ln]
        con = sqlite3.connect(':memory:')
        try:
            for wln, wsql in writes:
                if wln >= ln:
                    break
                try:
                    con.execute(wsql)
                except Exception:
                    pass
            try:
                rows = con.execute(sql).fetchall()
            except Exception:
                continue
        finally:
            con.close()
        n = len(rows)
        rowdist[n] = rowdist.get(n, 0) + 1
        # pinned 期望形态
        if not expected:
            pinned_none += 1
        elif len(expected) == 1 and 'values hashing to' in expected[0]:
            # "0 values hashing to xxx" → 空集 pinned
            if expected[0].strip().startswith('0 values'):
                pinned_empty += 1
            else:
                pinned_nonempty += 1
        elif all(not s.strip() for s in expected):
            pinned_empty += 1
        else:
            pinned_nonempty += 1
        if n > 0:
            nonzero.append((f, ln, n, (expected[0][:60] if expected else '-')))

    print('SQLite 输出行数分布:', dict(sorted(rowdist.items())))
    print(f'pinned 空集: {pinned_empty} / pinned 非空: {pinned_nonempty} / 无 pinned: {pinned_none}')
    print(f'非 0 行条目: {len(nonzero)}')
    for s in nonzero[:10]:
        print('  ', s)

if __name__ == '__main__':
    main()
