#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""修复 crdt.rs 借用冲突和 sm9/sign.rs Fp12 导入"""

# Fix 1: crdt.rs - restructure to avoid borrow conflict
path1 = r'f:\datachain\pks-db\src\storage\crdt.rs'
with open(path1, 'r', encoding='utf-8') as f:
    c1 = f.read()

old1 = '''        // 合并元素
        for (element, tags) in &other.elements {
            let entry = self.elements.entry(element.clone()).or_default();
            for tag in tags {
                if !entry.contains(tag) && !self.is_tombstoned(tag) {
                    entry.push(tag.clone());
                }
            }
        }'''

new1 = '''        // 合并元素（预计算墓碑状态，避免可变借用与 is_tombstoned 的不可变借用冲突）
        for (element, tags) in &other.elements {
            let tags_to_add: Vec<_> = tags
                .iter()
                .filter(|tag| !self.is_tombstoned(tag))
                .cloned()
                .collect();
            let entry = self.elements.entry(element.clone()).or_default();
            for tag in &tags_to_add {
                if !entry.contains(tag) {
                    entry.push(tag.clone());
                }
            }
        }'''

if old1 in c1:
    c1 = c1.replace(old1, new1)
    with open(path1, 'w', encoding='utf-8') as f:
        f.write(c1)
    print('CRDT_FIXED')
else:
    print('CRDT_PATTERN_NOT_FOUND')

# Fix 2: sm9/sign.rs - add Fp12 import
path2 = r'f:\datachain\pks-db\src\crypto\sm9\sign.rs'
with open(path2, 'r', encoding='utf-8') as f:
    c2 = f.read()

if 'Fp12::one' in c2 and 'Fp12' not in c2.split('use ')[0]:
    # Add Fp12 import after Fp import
    old2 = 'use super::super::field::Fp;'
    new2 = 'use super::super::field::Fp;\nuse super::super::field::fp12::Fp12;'
    if old2 in c2:
        c2 = c2.replace(old2, new2)
        with open(path2, 'w', encoding='utf-8') as f:
            f.write(c2)
        print('SIGN_FP12_FIXED')
    else:
        print('SIGN_FP12_IMPORT_PATTERN_NOT_FOUND')
else:
    print('SIGN_FP12_NO_CHANGE_NEEDED')

# Fix 3: Make fp12 module public in field/mod.rs
path3 = r'f:\datachain\pks-db\src\crypto\field\mod.rs'
with open(path3, 'r', encoding='utf-8') as f:
    c3 = f.read()
if 'mod fp12;' in c3 and 'pub mod fp12;' not in c3:
    c3 = c3.replace('mod fp12;', 'pub mod fp12;')
    with open(path3, 'w', encoding='utf-8') as f:
        f.write(c3)
    print('FIELD_FP12_PUB_FIXED')
else:
    print('FIELD_FP12_NO_CHANGE')
