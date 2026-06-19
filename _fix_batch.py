#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""批量修复预存在编译错误"""
import sys, re

def fix_file(path, fixes):
    with open(path, 'r', encoding='utf-8') as f:
        c = f.read()
    orig = c
    for old, new in fixes:
        if old in c:
            c = c.replace(old, new)
    if c != orig:
        with open(path, 'w', encoding='utf-8') as f:
            f.write(c)
        return True
    return False

# Fix 1: Add GPU_SM9_VERIFY_THRESHOLD to thresholds.rs
path1 = r'f:\datachain\pks-db\src\storage\gpu\thresholds.rs'
with open(path1, 'r', encoding='utf-8') as f:
    c1 = f.read()
if 'GPU_SM9_VERIFY_THRESHOLD' not in c1:
    # Add after GPU_SM3_HASH_THRESHOLD
    c1_new = c1.replace(
        'std::sync::atomic::AtomicUsize::new(256);\n',
        'std::sync::atomic::AtomicUsize::new(256);\n\n/// GPU SM9 验签阈值\npub static GPU_SM9_VERIFY_THRESHOLD: std::sync::atomic::AtomicUsize =\n    std::sync::atomic::AtomicUsize::new(128);\n',
        1  # only first occurrence
    )
    if c1_new != c1:
        with open(path1, 'w', encoding='utf-8') as f:
            f.write(c1_new)
        print('THRESHOLDS_FIXED')
    else:
        print('THRESHOLDS_PATTERN_NOT_FOUND')
else:
    print('THRESHOLDS_ALREADY_EXISTS')

# Fix 2: Export GPU_SM9_VERIFY_THRESHOLD from gpu/mod.rs
path2 = r'f:\datachain\pks-db\src\storage\gpu\mod.rs'
with open(path2, 'r', encoding='utf-8') as f:
    c2 = f.read()
if 'GPU_SM9_VERIFY_THRESHOLD' not in c2.split('pub use thresholds::GPU_SM3_HASH_THRESHOLD')[1] if 'pub use thresholds::GPU_SM3_HASH_THRESHOLD' in c2 else True:
    c2 = c2.replace(
        'pub use thresholds::GPU_SM3_HASH_THRESHOLD;',
        'pub use thresholds::GPU_SM3_HASH_THRESHOLD;\npub use thresholds::GPU_SM9_VERIFY_THRESHOLD;'
    )
    with open(path2, 'w', encoding='utf-8') as f:
        f.write(c2)
    print('GPU_MOD_FIXED')
else:
    print('GPU_MOD_ALREADY_EXPORTS')

# Fix 3: sm9/sign.rs - import Fp12
path3 = r'f:\datachain\pks-db\src\crypto\sm9\sign.rs'
with open(path3, 'r', encoding='utf-8') as f:
    c3 = f.read()
if 'Fp12' in c3 and 'use super::super::field' not in c3:
    # Add import at the top
    c3 = c3.replace(
        'use super::super::big_int::U256;',
        'use super::super::big_int::U256;\nuse super::super::field::fp12::Fp12;'
    )
    with open(path3, 'w', encoding='utf-8') as f:
        f.write(c3)
    print('SM9_SIGN_IMPORT_FIXED')
elif 'Fp12' in c3:
    print('SM9_SIGN_ALREADY_HAS_IMPORT')
else:
    print('SM9_SIGN_NO_FP12_USAGE')

# Fix 4: crdt.rs borrow issue
path4 = r'f:\datachain\pks-db\src\storage\crdt.rs'
with open(path4, 'r', encoding='utf-8') as f:
    c4 = f.read()
# Look for the borrow issue around line 254-256
if 'self.elements.entry(element.clone()).or_default();' in c4:
    # Need to extract tags before the entry call
    print('CRDT_BORROW_PATTERN_FOUND - needs manual fix')
else:
    print('CRDT_PATTERN_NOT_FOUND')
