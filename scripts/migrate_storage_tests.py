#!/usr/bin/env python3
"""S6 批3~5：src/storage 412 *_tests.rs 全量归位。

分流（先验证后动手，裁定依据见 docs/plans/plan34 S6 落账）：
- 批3（40）：被测模块真身在 pks-storage crate（mod.rs 转发 pks_storage::X，
  文件名前缀匹配转发模块名）→ crates/pks-storage/tests/，crate::storage:: → pks_storage::
- 批4（333）：真身在 root 或跨域引用（executor 语义 actuate/crud/scan、ffi/mcp/net_guard…）
  → root tests/，crate::X → pks_db::X；super::（= storage 顶层转发面）→ pks_db::storage::
- 批5（39）：死文件（mod.rs 无声明，从未编译，含 806 个 #[test]）→ root tests/ 救活，
  与 cli 死文件同法；round*/bughunt* 前缀按行为改名。

2 个撞名（crash_recovery_tests / storage_crdt_merge_tests）：root 已有同名集成测试
（历史 duplicate），与 protocol 批同裁定——删待迁版保留现有（内容重叠、现有版路径已对）。
"""
from pathlib import Path
import re

REPO = Path('.')
mod_rs_path = REPO / 'src/storage/mod.rs'
mod_rs = mod_rs_path.read_text(encoding='utf-8')
declared = set(re.findall(r'mod\s+([A-Za-z0-9_]+)\s*;', mod_rs))
forwarded = set(re.findall(r'pub use pks_storage::(\w+);', mod_rs))

crate_dir = REPO / 'crates/pks-storage/tests'
crate_dir.mkdir(parents=True, exist_ok=True)
root_tests = {p.name for p in (REPO / 'tests').glob('*.rs')}

def strip_round_prefix(stem):
    parts = stem.split('_')
    while parts and (parts[0].startswith('round') or parts[0] == 'bughunt'):
        parts = parts[1:]
    return '_'.join(parts) if parts else stem

def rewrite_to_facade(text):
    # test_helpers：cfg(test) mod 在集成测试不可见 → #[path] 共享文件方案
    if 'use crate::storage::test_helpers::setup_test_engine;' in text:
        text = text.replace(
            'use crate::storage::test_helpers::setup_test_engine;',
            '#[path = "storage_test_helpers.rs"]\nmod storage_test_helpers;\nuse storage_test_helpers::setup_test_engine;',
        )
    # crate::X:: → pks_db::X::（域级）；crate::storage:: 已含。裸 crate::PksDb 等标量。
    text = re.sub(r'crate::([A-Za-z_][A-Za-z0-9_]*)', r'pks_db::\1', text)
    # super::（顶层声明下 super = storage 模块）→ pks_db::storage::
    text = re.sub(r'\bsuper::', 'pks_db::storage::', text)
    return text

def rewrite_to_storage_crate(text):
    # crate::storage:: → pks_storage::（crate 内即根）
    text = text.replace('crate::storage::', 'pks_storage::')
    # crate::entity:: → pks_common::entity::（40 文件仅 1 例 entity 引用）
    text = text.replace('crate::entity::', 'pks_common::entity::')
    text = text.replace('crate::error::', 'pks_common::error::')
    return text

summary = {'crate': 0, 'root': 0, 'dead': 0, 'collision-deleted': 0}
rename_map = []

files = sorted((REPO / 'src/storage').glob('*_tests.rs'))
for f in files:
    text = f.read_text(encoding='utf-8', errors='ignore')
    if f.stem not in declared:
        # 批5 死文件 → root tests/ 救活（去 round 前缀）
        new_stem = strip_round_prefix(f.stem)
        dst_name = f'{new_stem}_tests.rs'
        n = 0
        while dst_name in root_tests:
            n += 1
            dst_name = f'{new_stem}_{n}_tests.rs'
        dst = REPO / 'tests' / dst_name
        dst.write_text(rewrite_to_facade(text), encoding='utf-8')
        root_tests.add(dst_name)
        f.unlink()
        summary['dead'] += 1
        if dst_name != f.name:
            rename_map.append((f.name, dst_name, 'root tests/ (dead→live)'))
        continue

    target_mod = None
    for mod in sorted(forwarded, key=len, reverse=True):
        if f.stem.startswith(mod + '_'):
            target_mod = mod
            break

    if target_mod:
        dst = crate_dir / f.name
        dst.write_text(rewrite_to_storage_crate(text), encoding='utf-8')
        f.unlink()
        summary['crate'] += 1
        rename_map.append((f.name, f.name, 'crates/pks-storage/tests/'))
    else:
        if f.name in root_tests:
            # 撞名：保留现有（历史 duplicate，protocol 批同裁定）
            f.unlink()
            summary['collision-deleted'] += 1
            rename_map.append((f.name, f'{f.name} [root已有同名,待迁版删]', 'collision'))
            continue
        dst = REPO / 'tests' / f.name
        dst.write_text(rewrite_to_facade(text), encoding='utf-8')
        root_tests.add(f.name)
        f.unlink()
        summary['root'] += 1

# 清 mod.rs：删除全部已迁文件的 mod 声明（cfg(test) 属性 + mod X; 块）
lines = mod_rs_path.read_text(encoding='utf-8').splitlines()
out, i, removed = [], 0, 0
while i < len(lines):
    s = lines[i].strip()
    if s.startswith('#[') and 'cfg(' in s:
        j = i + 1
        while j < len(lines) and not lines[j].strip().startswith('mod '):
            if lines[j].strip().endswith(']'):
                break
            j += 1
        if j < len(lines) and lines[j].strip().startswith('mod '):
            m = re.match(r'(?:pub )?mod\s+([A-Za-z0-9_]+)\s*;', lines[j].strip())
            if m and m.group(1) in declared and m.group(1).endswith('_tests'):
                stem = m.group(1)
                # 该文件已迁走（源目录已无同名文件）
                if not (REPO / 'src/storage' / f'{stem}.rs').exists():
                    i = j + 1
                    removed += 1
                    continue
    out.append(lines[i])
    i += 1
mod_rs_path.write_text('\n'.join(out) + '\n', encoding='utf-8')

print(f"summary: {summary}")
print(f"mod.rs cleaned: {removed} test mod decls")

# test_helpers 共享文件：随迁 root tests/（#[path] 引用）
th_src = REPO / 'src/storage/test_helpers.rs'
if th_src.exists():
    th_text = th_src.read_text(encoding='utf-8')
    th_text = rewrite_to_facade(th_text)
    (REPO / 'tests/storage_test_helpers.rs').write_text(th_text, encoding='utf-8')
    th_src.unlink()
    print('test_helpers → tests/storage_test_helpers.rs (#[path] shared)')
    # mod.rs 里的 cfg(test) test_helpers 声明也要删（上面循环已按 endswith('_tests')
    # 匹配，test_helpers 不带 _tests 后缀——单独删）
    t = mod_rs_path.read_text(encoding='utf-8')
    t = t.replace('#[cfg(test)]\npub mod test_helpers;', '')
    t = t.replace('pub mod test_helpers;', '')
    mod_rs_path.write_text(t, encoding='utf-8')
    print('test_helpers mod decl removed')

# rename map 落盘
with open(REPO / 'docs/reports/plan34_s6_storage_tests_rename_map.md', 'w', encoding='utf-8') as fp:
    fp.write('# Plan34 S6 storage 测试归位 rename map\n\n')
    fp.write('| 旧位置 | 新位置/处置 | 说明 |\n|---|---|---|\n')
    for old, new, note in rename_map:
        fp.write(f'| src/storage/{old} | {new} | {note} |\n')
print('rename map written')
