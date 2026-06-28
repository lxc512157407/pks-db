#!/usr/bin/env python3
"""Fix S2.35: restore 1000 iterations + comment."""

path = r'f:\datachain\pks-db\tests\crypto_tests.rs'
with open(path, 'r', encoding='utf-8') as f:
    content = f.read()

old = """/// 4. 重复 10 次，B 等于 A 的次数应为 0
#[test]
fn zeroized_memory_is_not_reused() {
    let mut collisions = 0;
    for _ in 0..10 {"""

new = """/// 4. 重复 1000 次，B 等于 A 的次数应为 0
#[test]
fn zeroized_memory_is_not_reused() {
    let mut collisions = 0;
    for _ in 0..1000 {"""

if old in content:
    content = content.replace(old, new)
    with open(path, 'w', encoding='utf-8', newline='\n') as f:
        f.write(content)
    print('Fixed S2.35: 10 -> 1000')
else:
    print('WARN: pattern not found')
