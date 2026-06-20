#!/usr/bin/env python3
"""Fix documentation numbers: 58 -> 64 in crypto docs."""

files = [
    r'f:\datachain\pks-db\docs\feature-inventory\crypto.md',
    r'f:\datachain\pks-db\docs\test-scenarios\crypto.md',
]

for path in files:
    with open(path, 'r', encoding='utf-8') as f:
        content = f.read()

    # Fix "58 个" / "58 passed" / "58 passed / 0 failed"
    original = content
    content = content.replace('**crypto 测试总计：58 个**', '**crypto 测试总计：64 个**')
    content = content.replace('**crypto 测试总计：58 passed / 0 failed**', '**crypto 测试总计：64 passed / 0 failed**')
    content = content.replace('crypto 测试总计：58', 'crypto 测试总计：64')

    # Also fix "10 次迭代" in test-scenarios
    if 'test-scenarios' in path:
        content = content.replace(
            '✅ S2.35 密钥生命周期（10 次迭代 0 碰撞）',
            '✅ S2.35 密钥生命周期（1000 次迭代 0 碰撞）'
        )

    if content != original:
        with open(path, 'w', encoding='utf-8', newline='\n') as f:
            f.write(content)
        print(f'Fixed: {path}')
    else:
        print(f'No changes: {path}')
