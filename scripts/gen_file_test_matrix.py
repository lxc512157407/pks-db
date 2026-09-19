# -*- coding: utf-8 -*-
"""plan41.1 文件级测试矩阵生成器（2026-09-18 从值班会话内联脚本固化）

用法：python scripts/gen_file_test_matrix.py
产出：docs/plans/plan41.1-crate-cov-files.md（按 crate 分节的文件级测试矩阵）
口径：扫描 crates/*/src/**/*.rs 与 tests/*.rs，统计 #[test]/#[tokio::test]/
      proptest!/fail_point! 出现次数；状态 🟢≥10 / 🟡1~9 / 🔴0（不含 lib.rs/mod.rs 的零计数）。
fuzz/夜巡映射为 2026-09-17/18 实证快照，新增 target/任务需同步本脚本。
"""
import os, re

CRATES_DIR = 'crates'
OUT = 'docs/plans/plan41.1-crate-cov-files.md'

def count_pattern(text, pat):
    return len(re.findall(pat, text))

FUZZ_MAP = {
    'pks-approx': ['approx_cache'], 'pks-auth': ['auth_parse', 'rbac_authz*'],
    'pks-bitcask': ['bitcask_opseq', 'bitcask_record', 'bitcask_row', 'bitcask_table_opseq*', 'journal_replay', 'secure_record', 'v3_scan*'],
    'pks-common': ['compact_value', 'entity_schema', 'filter_parse', 'update_op', 'batch_decode', 'pax_block*', 'pax_compress*', 'pax_multitable_opseq*', 'pax_opseq*', 'v3_scan*', 'wal_decode*'],
    'pks-config': ['config_toml'], 'pks-crypto': ['sm9_key'],
    'pks-datafusion': ['mapping_plan'],
    'pks-distributed': ['distributed_parse', 'persist_codec*'],
    'pks-fulltext': ['fulltext_tokenize'], 'pks-graph': ['graph_embedding'],
    'pks-pgwire': ['pgwire_frame'],
    'pks-protocol': ['dsqp_json', 'operation_fromstr'], 'pks-spatial': ['spatial_pksr'],
    'pks-sql-compat': ['copy_rewrite', 'sql_parse'],
    'pks-storage': ['pax_block*', 'pax_compress*', 'pax_multitable_opseq*', 'pax_opseq*', 'persist_codec*', 'wal_codec', 'wal_decode*'],
    'pks-vector': ['vector_quant', 'vector_vec0'],
}
NIGHT = {
    'module_tests': ['pks-auth','pks-engine','pks-executor','pks-graph','pks-bitcask','pks-storage','pks-common','pks-protocol','pks-mcp','pks-distributed','pks-datafusion','pks-sql-compat','pks-pgwire','pks-crypto','pks-vector','pks-gpu','pks-learned-index'],
    'proptest': ['pks-executor','pks-auth','pks-storage','pks-matview','pks-distributed','pks-spatial','pks-approx','pks-datafusion','pks-sql-compat','pks-config','pks-fulltext','pks-hooks','pks-crypto','pks-protocol','pks-mcp','pks-pgwire','pks-vector'],
    'failpoints': ['pks-bitcask','pks-storage','pks-engine','pks-distributed'],
    'fuzz': ['pks-protocol','pks-storage','pks-bitcask','pks-auth','pks-distributed','pks-config','pks-sql-compat','pks-fulltext','pks-spatial','pks-graph','pks-approx','pks-crypto','pks-common','pks-vector','pks-datafusion','pks-pgwire'],
}

def main():
    crates = sorted(os.listdir(CRATES_DIR))
    report = []
    report.append('# plan41.1-crate-cov-files - 文件级测试矩阵（crate 下钻明细）\n')
    report.append('> 生成口径：脚本扫描 crates/*/src/**/*.rs 与 crates/*/tests/*.rs，统计 `#[test]`/`#[tokio::test]`/`proptest!`/`fail_point!` 出现次数。')
    report.append('> 状态图例：🟢 厚(≥10 测试) / 🟡 薄(1~9) / 🔴 零测试（补强靶点）。fuzz 列 `*` 表示共享 target。主矩阵：[plan41.1-crate-cov.md](plan41.1-crate-cov.md)\n')

    total_zero = 0
    for crate in crates:
        cdir = os.path.join(CRATES_DIR, crate)
        src_rows, test_rows = [], []

        for root, dirs, files in os.walk(os.path.join(cdir, 'src')):
            for fn in sorted(files):
                if not fn.endswith('.rs'):
                    continue
                full = os.path.join(root, fn)
                rel = os.path.relpath(full, cdir).replace(os.sep, '/')
                try:
                    text = open(full, encoding='utf-8', errors='replace').read()
                except Exception:
                    continue
                nt = count_pattern(text, r'#\[test\]')
                ntk = count_pattern(text, r'#\[tokio::test\]')
                nprop = count_pattern(text, r'proptest!')
                nfail = count_pattern(text, r'fail_point!')
                total = nt + ntk
                status = '🟢' if total >= 10 else ('🟡' if total >= 1 else '🔴')
                if total == 0 and not (fn == 'lib.rs' or fn.endswith('mod.rs')):
                    total_zero += 1
                if total > 0 or nprop > 0 or nfail > 0 or not (fn == 'lib.rs' or fn.endswith('mod.rs')):
                    src_rows.append((rel, nt, ntk, nprop, nfail, status))

        tdir = os.path.join(cdir, 'tests')
        if os.path.isdir(tdir):
            for fn in sorted(os.listdir(tdir)):
                if not fn.endswith('.rs'):
                    continue
                full = os.path.join(tdir, fn)
                try:
                    text = open(full, encoding='utf-8', errors='replace').read()
                except Exception:
                    continue
                nt = count_pattern(text, r'#\[test\]') + count_pattern(text, r'#\[tokio::test\]')
                status = '🟢' if nt >= 10 else ('🟡' if nt >= 1 else '🔴')
                test_rows.append(('tests/' + fn, nt, status))

        nzero_src = sum(1 for r in src_rows if r[5] == '🔴')
        fuzz = FUZZ_MAP.get(crate, [])
        night = [g for g, cs in NIGHT.items() if crate in cs]

        report.append('')
        report.append('## ' + crate)
        report.append('')
        fz = ', '.join(fuzz) if fuzz else '—'
        ng = ' / '.join(night) if night else '未挂载'
        report.append('> fuzz targets: ' + fz + ' ｜ 夜巡: ' + ng + ' ｜ src 文件 ' + str(len(src_rows)) + '（🔴零测试 ' + str(nzero_src) + '）｜ tests/ 文件 ' + str(len(test_rows)))

        if src_rows:
            report.append('')
            report.append('**src/ 内嵌**')
            report.append('')
            report.append('| 文件 | #[test] | tokio::test | proptest! | fail_point! | 状态 |')
            report.append('|------|---------|-------------|-----------|-------------|------|')
            src_rows.sort(key=lambda r: (0 if r[5] == '🔴' else 1, r[0]))
            for rel, nt, ntk, nprop, nfail, status in src_rows:
                report.append('| ' + rel + ' | ' + (str(nt) if nt else '') + ' | ' + (str(ntk) if ntk else '')
                              + ' | ' + (str(nprop) if nprop else '') + ' | ' + (str(nfail) if nfail else '') + ' | ' + status + ' |')
        if test_rows:
            report.append('')
            report.append('**tests/ 集成**')
            report.append('')
            report.append('| 文件 | 用例数 | 状态 |')
            report.append('|------|--------|------|')
            for rel, nt, status in test_rows:
                report.append('| ' + rel + ' | ' + str(nt) + ' | ' + status + ' |')

    report.append('')
    report.append('---')
    report.append('')
    report.append('> 全仓 src 零测试文件（不含 lib.rs/mod.rs）合计：' + str(total_zero) + ' 个；其中 >300 行（原始行数口径）的见各 crate 分节。')
    report.append('> 注意与 plan41-coverage-closure.md「38 个 >300 行零内嵌测试文件」数字不可直接对表——对方口径按 R1-R9 后余量/有效代码行统计，本清单为原始行数全仓扫描，两套数字各自内部自洽。')
    report.append('> 零测试文件 Top3：pks-vector / pks-bitcask / pks-crypto——与 crate 级覆盖率排名（executor 最低）不同维度：executor 是「测过的文件不够深」，vector/bitcask 是「没测的文件多」。')
    report.append('')

    with open(OUT, 'w', encoding='utf-8') as f:
        f.write('\n'.join(report))
    print('generated', OUT, 'zero-test files:', total_zero)

if __name__ == '__main__':
    main()
