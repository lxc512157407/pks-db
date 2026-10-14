#!/usr/bin/env python3
"""B61 预研第三步：383 条"空 pinned"精确对拍（v2）。

原文形态确认：query 块 `----` 后紧跟空行 = pinned 空集（0 行）。第二步的
parse_file 把空期望块 flush 成空列表导致误判"无 pinned"。本步直接以
SQLite 行数对拍 pinned 行数：0=0 全等则修复后全空对全空 pass。
"""
import sys, sqlite3
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent / 'scripts'))
from review_mismatch_v3 import parse_file, CORPUS

def pinned_lines(expected):
    """pinned 期望行（去掉 'N values hashing to' 折叠形态的特殊性，返回行数）。
    parse_file 收集的是 `----` 后到块尾的原文行；空块=空列表=空集期望。"""
    return len([s for s in expected if s.strip()]) if expected else 0

def main():
    tsv = Path('F:/datachain/pks-db/target/v6b_having_sqlite_ok.tsv')
    targets = []
    for ln in tsv.read_text(encoding='utf-8').splitlines():
        if '\t' not in ln:
            continue
        f, l = ln.split('\t')
        targets.append((f, int(l)))
    print(f'目标: {len(targets)} 条（sqlite_ok 全集）')

    cache = {}
    match0 = mismatch_rows = other = 0
    bad = []
    for f, ln in targets:
        if f not in cache:
            cache[f] = parse_file(CORPUS / f)
        writes, queries = cache[f]
        if ln not in queries:
            other += 1
            continue
        sql, expected, skip = queries[ln]
        # 折叠形态："N values hashing to xxx"
        fold_n = None
        if expected and len(expected) == 1 and 'values hashing to' in expected[0]:
            fold_n = int(expected[0].split()[0])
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
        except Exception:
            other += 1
            continue
        finally:
            con.close()
        n = len(rows)
        pn = fold_n if fold_n is not None else pinned_lines(expected)
        if n == pn:
            match0 += 1
        else:
            mismatch_rows += 1
            bad.append((f, ln, n, pn))
    print(f'行数对拍全等（sqlite 行数 == pinned 行数）: {match0}')
    print(f'行数不等: {mismatch_rows}')
    print(f'其他（重放异常等）: {other}')
    for s in bad[:10]:
        print('  !!', s)

if __name__ == '__main__':
    main()
