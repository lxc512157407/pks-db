#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
根目录清理脚本 - 清理非法文件和目录

根据铁律 28 规范，清理根目录中的：
- 测试文件: test_*.wal
- 备份文件: backup*.pk*, backup*.txt, backup*.pksb
- 临时测试文件: r21_*.txt, test21_*.txt
- 编译产物目录: mutants.out/, site/, test/

用法: python scripts/cleanup_root.py
"""

import os
import sys
import glob
import shutil
from pathlib import Path

# 设置UTF-8编码输出
if sys.platform == 'win32':
    import codecs
    sys.stdout = codecs.getwriter('utf-8')(sys.stdout.detach())
    sys.stderr = codecs.getwriter('utf-8')(sys.stderr.detach())

def cleanup_root():
    """清理根目录的非法文件和目录"""

    # 获取脚本所在目录的父目录（项目根目录）
    script_dir = Path(__file__).parent
    project_root = script_dir.parent

    print(f"[*] Cleaning project root: {project_root}")
    print()

    # 切换到项目根目录
    os.chdir(project_root)

    # 需要删除的文件模式
    file_patterns = [
        "test_*.wal",
        "backup*.pk*",
        "backup*.txt",
        "r21_*.txt",
        "test21_*.txt",
        "备份*.pksb",  # 中文文件名
    ]

    # 需要删除的目录
    dirs_to_remove = [
        "mutants.out",
        "site",
        "test"
    ]

    deleted_files = 0
    deleted_dirs = 0

    # 删除文件
    print("[FILES] Cleaning files:")
    for pattern in file_patterns:
        files = glob.glob(pattern)
        if files:
            for file_path in files:
                try:
                    os.remove(file_path)
                    print(f"  [OK] Deleted: {file_path}")
                    deleted_files += 1
                except Exception as e:
                    print(f"  [FAIL] {file_path} - {e}")

    print()
    print("[DIRS] Cleaning directories:")

    # 删除目录
    for dir_name in dirs_to_remove:
        dir_path = Path(dir_name)
        if dir_path.exists() and dir_path.is_dir():
            try:
                shutil.rmtree(dir_path)
                print(f"  [OK] Deleted directory: {dir_name}/")
                deleted_dirs += 1
            except Exception as e:
                print(f"  [FAIL] {dir_name}/ - {e}")

    print()
    print("=" * 50)
    print(f"[DONE] Cleanup completed!")
    print(f"   Files deleted: {deleted_files}")
    print(f"   Directories deleted: {deleted_dirs}")
    print("=" * 50)

    return deleted_files, deleted_dirs

def preview_cleanup():
    """预览将要删除的文件（不实际删除）"""

    script_dir = Path(__file__).parent
    project_root = script_dir.parent
    os.chdir(project_root)

    print(f"[PREVIEW] Root directory cleanup: {project_root}")
    print()

    file_patterns = [
        "test_*.wal",
        "backup*.pk*",
        "backup*.txt",
        "r21_*.txt",
        "test21_*.txt",
        "backup*.pksb",  # 修改为英文模式
    ]

    dirs_to_remove = ["mutants.out", "site", "test"]

    total_files = 0
    total_dirs = 0

    print("[FILES] Files to be deleted:")
    for pattern in file_patterns:
        files = glob.glob(pattern)
        if files:
            print(f"  {pattern}: {len(files)} files")
            for file_path in files:
                print(f"    - {file_path}")
            total_files += len(files)

    print()
    print("[DIRS] Directories to be deleted:")
    for dir_name in dirs_to_remove:
        dir_path = Path(dir_name)
        if dir_path.exists():
            print(f"  - {dir_name}/")
            total_dirs += 1

    print()
    print("=" * 50)
    print(f"[SUMMARY] Preview: {total_files} files, {total_dirs} directories")
    print("=" * 50)

if __name__ == "__main__":
    import sys

    if len(sys.argv) > 1 and sys.argv[1] == "--preview":
        preview_cleanup()
    else:
        # 默认先预览，再执行清理
        print("[PREVIEW] Showing files to be deleted...")
        preview_cleanup()
        print()

        response = input("Confirm deletion? (y/N): ")
        if response.lower() == 'y':
            cleanup_root()
        else:
            print("[CANCEL] Cleanup operation cancelled")