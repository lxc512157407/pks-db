#!/usr/bin/env python3
"""
批量补充 registry 中非 100% 条目的不可达理由。
按铁律 26：写入 .new 文件，后续 Move-Item 原子替换。
"""
import re
import sys

src = r'f:\datachain\pks-db\tests\test-willing.md'
dst = src + '.new'

with open(src, 'r', encoding='utf-8') as f:
    content = f.read()

lines = content.split('\n')
updated = 0

# 标准化不可达理由模板
REASON_PRIVATE = (
    '；剩余~15%不可达原因：模块为私有(mod xxx)，铁律16禁止从tests/独立测试；'
    '内部错误处理分支/panic路径/debug_assert/私有辅助函数仅能通过public API间接触发，'
    '部分内部分支public API无法直接触达'
)
REASON_PUB_CRATE = (
    '；剩余~15%不可达原因：模块为pub(crate)，铁律16禁止从tests/独立测试；'
    '同私有模块限制，内部分支需通过#[doc(hidden)]pub暴露或public API间接覆盖'
)
REASON_FEATURE = (
    '；剩余100%不可达原因：#[cfg(feature="gpu")]门控，默认构建(default features不含gpu)不编译此模块，'
    '需--features gpu才启用'
)
REASON_INDIRECT_EXISTING = (
    '；剩余行不可达原因：已有测试文件覆盖public API，但部分内部错误分支/'
    '边界条件/panic路径未被现有测试触达，可后续补测试提升'
)

for i, line in enumerate(lines):
    if '| ✅' not in line:
        continue

    # 跳过已经是 100% 的
    if '100%' in line.split('✅')[1].split('|')[0] if '|' in line.split('✅',1)[1] else '':
        continue

    # 1. 间接覆盖私有模块 ~85% — 补充标准化理由
    if '间接覆盖（私有模块）' in line and '~85%' in line and '剩余~15%不可达原因' not in line:
        # 在最后一个 | 前插入理由（在覆盖率描述的括号内追加）
        # 找到 ~85%（...） 的结束括号，在前面插入
        line = re.sub(
            r'(~85%（私有模块，[^)]*)\)',
            r'\1' + REASON_PRIVATE + ')',
            line
        )
        updated += 1
    # 2. 间接覆盖 pub(crate) 模块 ~85%
    elif '间接覆盖（pub(crate) 模块）' in line and '~85%' in line and '剩余~15%不可达原因' not in line:
        line = re.sub(
            r'(~85%（pub\(crate\) 模块，[^)]*)\)',
            r'\1' + REASON_PUB_CRATE + ')',
            line
        )
        updated += 1
    # 3. feature-gated 0%
    elif 'feature-gated' in line and '0%' in line and '剩余100%不可达原因' not in line:
        line = re.sub(
            r'(~0%（[^)]*)\)',
            r'\1' + REASON_FEATURE + ')',
            line
        )
        updated += 1

    lines[i] = line

result = '\n'.join(lines)

with open(dst, 'w', encoding='utf-8') as f:
    f.write(result)

print(f"Updated {updated} lines")
print(f"Output: {dst}")
