#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""修复 crypto/field/mod.rs 和 crypto/sm9/g2.rs 的预存在编译错误"""
import sys

# Fix 1: Make fp module public in field/mod.rs
path1 = r'f:\datachain\pks-db\src\crypto\field\mod.rs'
with open(path1, 'r', encoding='utf-8') as f:
    c1 = f.read()

old1 = 'mod fp;\nmod fp12;\nmod fp4;\nmod fp6;'
new1 = 'pub mod fp;\nmod fp12;\nmod fp4;\nmod fp6;'

if old1 in c1:
    c1 = c1.replace(old1, new1)
    with open(path1, 'w', encoding='utf-8') as f:
        f.write(c1)
    print('FIELD_MOD_FIXED')
else:
    print('FIELD_MOD_NOT_FOUND')

# Fix 2: Fix sm3_hash usage in sm9/g2.rs
path2 = r'f:\datachain\pks-db\src\crypto\sm9\g2.rs'
with open(path2, 'r', encoding='utf-8') as f:
    c2 = f.read()

# Fix import
c2 = c2.replace(
    'use super::super::sm3::sm3_hash;',
    'use super::super::sm3::Sm3Hash;'
)

# Fix function calls
c2_new = c2.replace('sm3_hash(&input)', 'Sm3Hash::hash(&input)')
c2_new = c2_new.replace('sm3_hash(&hash)', 'Sm3Hash::hash(&hash)')

if c2_new != c2:
    with open(path2, 'w', encoding='utf-8') as f:
        f.write(c2_new)
    print('SM9_G2_FIXED')
else:
    print('SM9_G2_NOT_FOUND')
