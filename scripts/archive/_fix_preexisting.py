#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""修复预存在编译错误以解锁测试"""
import sys

# Fix 1: g2.rs - remaining sm3_hash reference
path = r'f:\datachain\pks-db\src\crypto\sm9\g2.rs'
with open(path, 'r', encoding='utf-8') as f:
    c = f.read()
# Replace any remaining sm3_hash calls
c_new = c.replace('sm3_hash(&hash)', 'Sm3Hash::hash(&hash)')
if c_new != c:
    with open(path, 'w', encoding='utf-8') as f:
        f.write(c_new)
    print('G2_RS_FIXED')
else:
    print('G2_RS_NO_CHANGE:', repr(c[c.find('hash2 ='):c.find('hash2 =')+40]))

# Fix 2: thresholds.rs - add GPU_SM3_HASH_THRESHOLD
path2 = r'f:\datachain\pks-db\src\storage\gpu\thresholds.rs'
with open(path2, 'r', encoding='utf-8') as f:
    c2 = f.read()

if 'GPU_SM3_HASH_THRESHOLD' not in c2:
    old2 = '''pub static GPU_SCAN_THRESHOLD: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(5000);'''
    new2 = '''pub static GPU_SCAN_THRESHOLD: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(5000);

/// GPU SM3 批量哈希阈值（低于此值使用 CPU）
pub static GPU_SM3_HASH_THRESHOLD: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(1024);'''
    if old2 in c2:
        c2 = c2.replace(old2, new2)
        with open(path2, 'w', encoding='utf-8') as f:
            f.write(c2)
        print('THRESHOLDS_FIXED')
    else:
        print('THRESHOLDS_PATTERN_NOT_FOUND')
else:
    print('THRESHOLDS_ALREADY_EXISTS')

# Fix 3: Check if GPU_SM3_HASH_THRESHOLD is exported from gpu/mod.rs
path3 = r'f:\datachain\pks-db\src\storage\gpu\mod.rs'
with open(path3, 'r', encoding='utf-8') as f:
    c3 = f.read()
if 'GPU_SM3_HASH_THRESHOLD' not in c3:
    # Add export
    if 'pub use thresholds::' in c3:
        c3 = c3.replace(
            'pub use thresholds::',
            'pub use thresholds::GPU_SM3_HASH_THRESHOLD;\npub use thresholds::'
        )
        with open(path3, 'w', encoding='utf-8') as f:
            f.write(c3)
        print('GPU_MOD_EXPORT_FIXED')
    else:
        print('GPU_MOD_NO_THRESHOLD_EXPORT found, adding...')
        c3 = c3.replace('pub mod thresholds;', 'pub mod thresholds;\npub use thresholds::GPU_SM3_HASH_THRESHOLD;')
        with open(path3, 'w', encoding='utf-8') as f:
            f.write(c3)
        print('GPU_MOD_EXPORT_FIXED_V2')
else:
    print('GPU_MOD_ALREADY_EXPORTS')

# Fix 4: gmcrypto_provider.rs - ok_or_else on Result (should be map_err)
path4 = r'f:\datachain\pks-db\src\storage\secure_record\gmcrypto_provider.rs'
with open(path4, 'r', encoding='utf-8') as f:
    c4 = f.read()
# sm9_unwrap returns Result, not Option, so ok_or_else should be map_err
old4 = '.ok_or_else(|| PksError::StorageError("SM9 瑙ｅ瘑澶辫触".into()))'
new4 = '.map_err(|e| PksError::StorageError(format!("SM9 unwrap failed: {:?}", e)))'
if old4 in c4:
    c4 = c4.replace(old4, new4)
    with open(path4, 'w', encoding='utf-8') as f:
        f.write(c4)
    print('GMCRYPTO_FIXED')
else:
    # Try to find the actual pattern
    if 'ok_or_else' in c4 and 'sm9_unwrap' in c4:
        print('GMCRYPTO_PATTERN_DIFFERENT - will check manually')
    else:
        print('GMCRYPTO_NO_PATTERN')
