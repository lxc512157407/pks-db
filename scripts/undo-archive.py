#!/usr/bin/env python3
"""
撤销错误归档 - 将重要测试移回主目录
"""

import os
import shutil
from pathlib import Path

ARCHIVE_DIR = Path("tests/archive")
TESTS_DIR = Path("tests")

# 重要文件分类
IMPORTANT_PATTERNS = {
    'security': ['ssrf', 'net_guard', 'attack', 'security'],
    'bughunt': ['bughunt'],
    'crypto': ['crypto_', 'sm2_', 'sm3_', 'sm4_', 'sm9_'],
    'verification': ['golden', 'verification', 'invariant']
}

# 临时文件模式（保留在archive中）
TEMP_PATTERNS = [
    'debug', 'compact', 'generate_data', 'cov_',
    'temp', 'diagnostic', 'gpu_diag'
]

def is_important(filename):
    """判断文件是否重要"""
    # 检查是否匹配临时文件模式
    for pattern in TEMP_PATTERNS:
        if pattern in filename:
            return False

    # 检查是否匹配重要文件模式
    for category, patterns in IMPORTANT_PATTERNS.items():
        for pattern in patterns:
            if pattern in filename:
                return True

    return False

def main():
    print("=" * 80)
    print("撤销错误归档 - 将重要测试移回主目录")
    print("=" * 80)

    # 统计archive文件
    archive_files = list(ARCHIVE_DIR.glob("*.rs"))
    total_files = len(archive_files)

    # 分类文件
    important_files = []
    temp_files = []

    for file in archive_files:
        if is_important(file.name):
            important_files.append(file)
        else:
            temp_files.append(file)

    print(f"\n[文件统计]")
    print(f"  总文件数: {total_files}")
    print(f"  重要文件: {len(important_files)} 个")
    print(f"  临时文件: {len(temp_files)} 个")

    # 移动重要文件
    moved_count = 0
    for file in important_files:
        target = TESTS_DIR / file.name
        shutil.move(str(file), str(target))
        moved_count += 1
        print(f"  [移动] {file.name}")

    print(f"\n[完成]")
    print(f"  移动文件: {moved_count} 个")
    print(f"  保留文件: {len(temp_files)} 个")
    print(f"  保留率: {len(temp_files)/total_files*100:.1f}%")

if __name__ == "__main__":
    main()
