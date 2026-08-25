#!/usr/bin/env python3
"""S6 批2：cli(9) + crypto(5) + auth(1) 测试归位 root tests/。

分流裁定（每个文件先验证再断言）：
- cli 9 文件 → tests/：其中 4 个是死文件（无 mod 声明），mv 后从死代码变为活集成测试（救回 ~74 test）。
  改写 crate::cli:: → pks_db::cli::、crate::PksDb → pks_db::PksDb、crate::ffi:: → pks_db::ffi::。
- crypto 5 文件 → tests/：全部 cfg(all(test, feature="crypto-gm")) 门控，跨域引用
  storage::crypto_guard（真身 pks-bitcask）/storage::pipeline_core/storage::core，留根做集成测试。
  feature 门转为文件内 #![cfg(feature = "crypto-gm")]（lib 编译面不带 test）。
- auth 1 文件 → tests/：跨 crate 集成（engine/executor/storage），auth/mod.rs 注释已预告"回根"。
- engine 3 文件（src/engine_tests.rs + 2 个 #[path] 子模块）：engine_tests 通过
  `use super::*` 依赖 lib.rs 的 cfg(test) 上下文 + TEST_LOCK 共享，且 admin/plan4 经
  #[path] 挂在 engine_tests 下 —— 不迁（迁了要拆三文件改共享锁，收益低风险高），保留原样。
"""
from pathlib import Path
import re

REPO = Path('.')
tests_dir = REPO / 'tests'

# (src, dst, extra_rewrites)
PLAN = [
    # cli 域 9 文件
    ('src/cli/cli_boundary_attack_tests.rs', 'cli_boundary_attack_tests.rs'),
    ('src/cli/cli_boundary_tests.rs', 'cli_boundary_tests.rs'),
    ('src/cli/cli_command_tests.rs', 'cli_command_tests.rs'),
    ('src/cli/cli_comprehensive_boundary_tests.rs', 'cli_comprehensive_boundary_tests.rs'),
    ('src/cli/cli_round17_boundary_tests.rs', 'cli_round17_boundary_tests.rs'),
    ('src/cli/cli_tests.rs', 'cli_tests.rs'),
    ('src/cli/round18_cli_boundary_tests.rs', 'round18_cli_boundary_tests.rs'),
    ('src/cli/round22_ffi_and_cli_boundary_tests.rs', 'round22_ffi_and_cli_boundary_tests.rs'),
    ('src/cli/round30_cli_boundary_tests.rs', 'round30_cli_boundary_tests.rs'),
    # crypto 域 5 文件（跨域集成，留根）
    ('src/crypto/crypto_deep_bug_verification_tests.rs', 'crypto_deep_bug_verification_tests.rs'),
    ('src/crypto/crypto_guard_guard_tests.rs', 'crypto_guard_guard_tests.rs'),
    ('src/crypto/crypto_guard_integrity_tests.rs', 'crypto_guard_integrity_tests.rs'),
    ('src/crypto/crypto_guard_tests.rs', 'crypto_guard_tests.rs'),
    ('src/crypto/round48_crypto_guard_boundary_tests.rs', 'crypto_guard_boundary_tests.rs'),
    # auth 域 1 文件（跨 crate 集成，留根）
    ('src/auth/auth_domain_integration_tests.rs', 'auth_domain_integration_tests.rs'),
]

tests_dir.mkdir(exist_ok=True)

for src_rel, dst_name in PLAN:
    src = REPO / src_rel
    dst = tests_dir / dst_name
    if not src.exists():
        print(f'SKIP (missing): {src_rel}')
        continue
    if dst.exists():
        print(f'SKIP (dst exists): {dst}')
        continue

    text = src.read_text(encoding='utf-8', errors='ignore')

    # 通用改写：crate::X:: → pks_db::X::；裸 crate::PksDb 等标量 → pks_db::
    text = re.sub(r'crate::cli::', 'pks_db::cli::', text)
    text = re.sub(r'crate::ffi::', 'pks_db::ffi::', text)
    text = re.sub(r'crate::auth::', 'pks_db::auth::', text)
    text = re.sub(r'crate::storage::', 'pks_db::storage::', text)
    text = re.sub(r'crate::engine::', 'pks_db::engine::', text)
    text = re.sub(r'crate::executor::', 'pks_db::executor::', text)
    text = re.sub(r'crate::entity::', 'pks_db::entity::', text)
    text = re.sub(r'crate::protocol::', 'pks_db::protocol::', text)
    text = re.sub(r'use crate::PksDb', 'use pks_db::PksDb', text)
    text = re.sub(r'crate::PksDb', 'pks_db::PksDb', text)

    # crypto 5 文件：feature 门从 mod 声明转文件内属性
    if src_rel.startswith('src/crypto/'):
        gate = '#![cfg(feature = "crypto-gm")]\n'
        if gate not in text:
            text = gate + text

    dst.write_text(text, encoding='utf-8')
    src.unlink()
    print(f'Moved: {src_rel} -> tests/{dst_name}')

# mod 声明清理
def clean_mod_decls(mod_path, stems):
    p = REPO / mod_path
    if not p.exists():
        print(f'SKIP mod clean (missing): {mod_path}')
        return
    lines = p.read_text(encoding='utf-8').splitlines()
    out, i, removed = [], 0, 0
    while i < len(lines):
        s = lines[i].strip()
        if s.startswith('#[') and 'cfg(' in s:
            j = i + 1
            # 属性可能多行（cfg(all(test, feature=...)) 跨行）
            while j < len(lines) and not lines[j].strip().startswith('mod '):
                if lines[j].strip().endswith(']'):
                    break
                j += 1
            if j < len(lines) and lines[j].strip().startswith('mod '):
                m = re.match(r'mod\s+([A-Za-z0-9_]+)\s*;', lines[j].strip())
                if m and m.group(1) in stems:
                    i = j + 1
                    removed += 1
                    continue
        out.append(lines[i])
        i += 1
    p.write_text('\n'.join(out) + '\n', encoding='utf-8')
    print(f'Cleaned {mod_path}: removed {removed} mod decls')

clean_mod_decls('src/cli/mod.rs', {
    'cli_boundary_attack_tests', 'cli_boundary_tests', 'cli_command_tests',
    'cli_comprehensive_boundary_tests', 'cli_round17_boundary_tests', 'cli_tests',
    'round18_cli_boundary_tests', 'round22_ffi_and_cli_boundary_tests',
    'round30_cli_boundary_tests',
})
clean_mod_decls('src/crypto/mod.rs', {
    'crypto_deep_bug_verification_tests', 'crypto_guard_guard_tests',
    'crypto_guard_integrity_tests', 'crypto_guard_tests',
    'round48_crypto_guard_boundary_tests',
})
clean_mod_decls('src/auth/mod.rs', {'auth_domain_integration_tests'})

print('done')
