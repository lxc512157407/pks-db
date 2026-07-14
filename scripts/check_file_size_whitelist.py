#!/usr/bin/env python3
"""
文件大小检查脚本（支持白名单）
检查源代码文件是否超过大小限制，白名单文件除外
"""

import os
import sys
from pathlib import Path

# 源代码文件大小限制
SOURCE_LIMIT = 400
# 数据结构文件大小限制
DATA_STRUCTURE_LIMIT = 600

# 白名单文件（这些文件已分析过，确认不需要拆分）
WHITELIST = {
    "src/entity/extended_types.rs",  # 486行 - 核心类型系统
    "src/executor/state.rs",          # 502行 - 执行器状态管理
    "src/engine/mod.rs",              # 547行 - 数据库引擎API
    "src/datafusion/router.rs",      # 418行 - 数据路由核心
}

def count_lines(filepath):
    """计算文件行数"""
    try:
        with open(filepath, 'r', encoding='utf-8') as f:
            return len(f.readlines())
    except Exception as e:
        print(f"Warning: Could not read {filepath}: {e}")
        return 0

def is_source_file(filepath):
    """判断是否为源代码文件"""
    return filepath.endswith('.rs')

def check_file_sizes(root_dir):
    """检查文件大小"""
    issues = []
    src_dir = Path(root_dir) / "src"

    if not src_dir.exists():
        print(f"Source directory not found: {src_dir}")
        return issues

    # 遍历所有源代码文件
    for rs_file in src_dir.rglob("*.rs"):
        # 跳过测试文件
        if "test" in rs_file.parts or rs_file.name.startswith("test_"):
            continue

        # 获取相对路径
        rel_path = rs_file.relative_to(root_dir)
        rel_path_str = str(rel_path).replace("\\", "/")

        # 检查是否在白名单中
        if rel_path_str in WHITELIST:
            print(f"✓ Whitelisted: {rel_path_str}")
            continue

        line_count = count_lines(rs_file)
        limit = SOURCE_LIMIT

        if line_count > limit:
            issues.append({
                'file': rel_path_str,
                'lines': line_count,
                'limit': limit,
                'excess': line_count - limit
            })

    return issues

def main():
    """主函数"""
    script_dir = Path(__file__).parent
    root_dir = script_dir.parent

    print("Checking file sizes (whitelist enabled)...")
    print(f"Source files limit: {SOURCE_LIMIT} lines")
    print(f"Whitelisted files: {len(WHITELIST)}")

    issues = check_file_sizes(root_dir)

    if issues:
        print(f"\n❌ Found {len(issues)} files exceeding size limit:")
        for issue in issues:
            print(f"  {issue['file']}: {issue['lines']} lines (exceeds {issue['limit']} by {issue['excess']} lines)")

        # 如果有新问题，提示可以申请加入白名单
        print(f"\n💡 Tip: If you believe a file should not be split due to business importance,")
        print(f"   you can request to add it to the whitelist in .claude/FILE_SIZE_WHITELIST.md")
        sys.exit(1)
    else:
        print("\n✅ All source files within size limits (or whitelisted)")
        sys.exit(0)

if __name__ == "__main__":
    main()