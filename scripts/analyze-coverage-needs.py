#!/usr/bin/env python3
"""
分析项目模块和测试覆盖需求
"""

import os
from pathlib import Path
from collections import defaultdict

SRC_DIR = Path("src")
TESTS_DIR = Path("tests")

def analyze_module_structure():
    """分析源代码模块结构"""
    modules = defaultdict(lambda: defaultdict(list))

    for root, dirs, files in os.walk(SRC_DIR):
        root_path = Path(root)
        for file in files:
            if file.endswith(".rs") and not file.startswith("."):
                rel_path = root_path.relative_to(SRC_DIR)
                if len(rel_path.parts) > 0:
                    module = rel_path.parts[0]
                    submodule = "/".join(rel_path.parts[1:]) if len(rel_path.parts) > 1 else "root"
                    modules[module][submodule].append(file)

    return modules

def analyze_test_coverage():
    """分析测试覆盖情况"""
    test_files = defaultdict(list)

    for root, dirs, files in os.walk(TESTS_DIR):
        # 跳过归档文件
        if "archive" in root:
            continue

        for file in files:
            if file.endswith(".rs"):
                # 提取模块名称（遵循命名规范）
                if file.endswith("_tests.rs"):
                    module_name = file.replace("_tests.rs", "")
                    test_files[module_name].append(file)

    return test_files

def main():
    print("=" * 80)
    print("PKS-DB 项目模块结构和测试覆盖需求分析")
    print("=" * 80)

    # 分析源代码模块
    print("\n【源代码模块结构】")
    modules = analyze_module_structure()

    # 按模块大小排序
    sorted_modules = sorted(modules.items(), key=lambda x: sum(len(v) for v in x[1].values()), reverse=True)

    print(f"\n主要模块统计：")
    for module, submodules in sorted_modules[:10]:
        total_files = sum(len(files) for files in submodules.values())
        print(f"  {module}: {total_files} 个文件")

    # 分析测试文件
    print("\n【测试文件分析】")
    test_files = analyze_test_coverage()
    print(f"  测试文件数量: {sum(len(files) for files in test_files.values())} 个")

    # 分析覆盖缺口
    print("\n【测试覆盖缺口分析】")

    # 主要源代码模块
    main_modules = set(modules.keys())

    # 有测试的模块（从测试文件名推断）
    tested_modules = set()
    for test_file in test_files.keys():
        # 简单的映射逻辑
        for module in main_modules:
            if module in test_file or test_file in module:
                tested_modules.add(module)

    # 未充分测试的模块
    uncovered_modules = main_modules - tested_modules

    print(f"\n未充分测试的主要模块: {len(uncovered_modules)} 个")
    for module in sorted(uncovered_modules):
        if module in modules:
            file_count = sum(len(files) for files in modules[module].values())
            print(f"  - {module}: {file_count} 个文件")

    # 重点领域分析
    print("\n【重点测试领域】")

    critical_modules = {
        "storage": "存储引擎核心",
        "executor": "查询执行引擎",
        "crypto": "国密算法实现",
        "cache": "缓存管理",
        "entity": "实体管理",
        "protocol": "协议处理"
    }

    for module, description in critical_modules.items():
        if module in modules:
            file_count = sum(len(files) for files in modules[module].values())
            test_count = len(test_files.get(module, []))
            coverage = f"{test_count}/{file_count}" if file_count > 0 else "N/A"
            print(f"  {module} ({description}): {file_count} 个源文件, {test_count} 个测试文件")

    print("\n【推荐测试优先级】")
    print("  高优先级（核心功能）:")
    print("    - storage/*: 存储引擎核心功能测试")
    print("    - executor/*: 查询执行引擎测试")
    print("    - crypto/*: 国密算法正确性验证")

    print("  中优先级（性能和稳定性）:")
    print("    - cache/*: 缓存一致性和性能测试")
    print("    - entity/*: 实体管理和关系测试")
    print("    - protocol/*: 协议处理测试")

    print("  低优先级（辅助功能）:")
    print("    - cli/*: 命令行界面测试")
    print("    - config/*: 配置管理测试")
    print("    - monitoring/*: 监控功能测试")

if __name__ == "__main__":
    main()
