#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""修复 gpu/types.rs 中缺失的 str_values 字段"""
import sys

path = r'f:\datachain\pks-db\src\storage\gpu\types.rs'

with open(path, 'r', encoding='utf-8') as f:
    content = f.read()

old = '''/// 列式过滤输入
#[derive(Debug, Clone)]
pub struct ColumnFilterInput {
    /// 列名
    pub column: String,
    /// 列数据（f64 数值列，字符串列需预编码）
    pub values: Vec<f64>,
    /// 过滤操作
    pub op: FilterOp,
}'''

new = '''/// 列式过滤输入
#[derive(Debug, Clone)]
pub struct ColumnFilterInput {
    /// 列名
    pub column: String,
    /// 列数据（f64 数值列，字符串列需预编码）
    pub values: Vec<f64>,
    /// GPU8: 字符串列的原始值（可选，用于精确字符串比较）
    pub str_values: Option<Vec<String>>,
    /// 过滤操作
    pub op: FilterOp,
}'''

if old not in content:
    print('OLD_NOT_FOUND')
    sys.exit(1)

content = content.replace(old, new)

with open(path, 'w', encoding='utf-8') as f:
    f.write(content)

print('REPLACED_OK')
