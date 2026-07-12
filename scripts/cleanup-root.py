#!/usr/bin/env python3
"""
PKS-DB 项目根目录清理脚本（Python 版本）
清理临时文件、测试输出、编译缓存等垃圾文件
"""

import os
import shutil
from pathlib import Path
from datetime import datetime

# 配置
PROJECT_ROOT = Path.cwd()

# 颜色输出
class Colors:
    GREEN = '\033[0;32m'
    RED = '\033[0;31m'
    YELLOW = '\033[1;33m'
    BLUE = '\033[0;34m'
    NC = '\033[0m'

    @staticmethod
    def green(text):
        return f"{Colors.GREEN}{text}{Colors.NC}"

    @staticmethod
    def red(text):
        return f"{Colors.RED}{text}{Colors.NC}"

    @staticmethod
    def yellow(text):
        return f"{Colors.YELLOW}{text}{Colors.NC}"

    @staticmethod
    def blue(text):
        return f"{Colors.BLUE}{text}{Colors.NC}"

def log_info(msg):
    print(Colors.green(f"[INFO] {msg}"))

def log_warn(msg):
    print(Colors.yellow(f"[WARN] {msg}"))

def log_error(msg):
    print(Colors.red(f"[ERROR] {msg}"))

def log_step(msg):
    print(Colors.blue(f"[STEP] {msg}"))

def get_size(path):
    """获取文件或目录大小"""
    if path.is_dir():
        return sum(f.stat().st_size for f in path.rglob('*') if f.is_file())
    else:
        return path.stat().st_size

def format_size(size):
    """格式化文件大小"""
    for unit in ['B', 'KB', 'MB', 'GB']:
        if size < 1024.0:
            return f"{size:.1f} {unit}"
        size /= 1024.0
    return f"{size:.1f} TB"

def cleanup_root():
    """主清理函数"""
    log_info("开始清理项目根目录...")
    print()

    os.chdir(PROJECT_ROOT)

    # 1. 清理变异测试输出
    log_step("1. 清理变异测试输出")
    for name in ['mutants.out', 'mutants.out.old']:
        path = Path(name)
        if path.exists():
            size = format_size(get_size(path))
            log_warn(f"  删除 {name}/ ({size})")
            shutil.rmtree(path)

    # 2. 清理临时编译目录
    log_step("2. 清理临时编译目录")
    for path in PROJECT_ROOT.glob('target-*'):
        if path.is_dir() and path.name != 'target':
            size = format_size(get_size(path))
            log_warn(f"  删除 {path.name}/ ({size})")
            shutil.rmtree(path)

    # 3. 清理空目录
    log_step("3. 清理空目录")
    path = Path('pattern_cache_test')
    if path.exists() and path.is_dir():
        if not list(path.iterdir()):
            log_warn("  删除空目录 pattern_cache_test/")
            path.rmdir()
        else:
            log_info("  保留 pattern_cache_test/ (非空)")

    # 4. 移动基准测试结果
    log_step("4. 整理基准测试结果")
    src = Path('sm_crypto_bench_result.txt')
    if src.exists():
        log_info("  移动 sm_crypto_bench_result.txt → benches/reports/")
        dest = Path('benches/reports') / src.name
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.move(str(src), str(dest))

    # 5. 归档代码审计报告
    log_step("5. 归档代码审计报告")
    path = Path('code-audit-report')
    if path.exists():
        size = format_size(get_size(path))
        log_info(f"  移动 code-audit-report/ → docs/archive/reports/")
        dest = Path('docs/archive/reports/code-audit-report')
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.move(str(path), str(dest))

    # 6. 归集重复检测报告
    log_step("6. 归集重复检测报告")
    path = Path('report')
    if path.exists():
        log_info("  移动 report/ → docs/archive/code-quality/")
        dest = Path('docs/archive/code-quality/jscpd-report')
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.move(str(path), str(dest))

    path = Path('reports/jscpd')
    if path.exists():
        log_info("  移动 reports/jscpd → docs/archive/code-quality/")
        dest = Path('docs/archive/code-quality/jscpd-new')
        shutil.move(str(path), str(dest))
        try:
            Path('reports').rmdir()
        except:
            pass

    # 7. 检查测试数据
    log_step("7. 检查测试数据文件")
    path = Path('test_data_500w.txt')
    if path.exists():
        size = format_size(get_size(path))
        log_warn(f"  发现大文件: test_data_500w.txt ({size})")
        log_warn("  这是测试数据文件，请确认是否需要保留")
        log_warn("  如需删除，请手动运行: rm test_data_500w.txt")

    # 8. 清理其他临时文件
    log_step("8. 清理其他临时文件")
    temp_patterns = ['*.out', '*.old', '*.tmp', '*.bak', '*~']
    for pattern in temp_patterns:
        for path in PROJECT_ROOT.glob(pattern):
            if path.is_file():
                log_warn(f"  删除 {path.name}")
                path.unlink()

    # 生成报告
    print()
    log_info("清理完成！")
    print()
    print("=" * 50)
    print("   项目根目录清理报告")
    print("=" * 50)
    print()

    log_info("当前目录结构：")
    print()
    print(">> 编译输出")
    target_path = Path('target')
    if target_path.exists():
        print(f"  target/ ({format_size(get_size(target_path))})")
    else:
        print("  target/ (不存在)")
    print()
    print(">> 基准测试")
    print("  benches/reports/ - 基准测试报告")
    print()
    print(">> 问题跟踪")
    print("  questions/ - 架构性问题待办")
    print()
    print(">> 配置文件")
    print("  config/ - 配置文件模板")
    print()
    print(">> 文档")
    print("  docs/ - 项目文档")
    print()

    log_info("建议的后续操作：")
    print("  1. 如果不需要 test_data_500w.txt，可手动删除")
    print("  2. 运行 git status 查看变更")
    print("  3. 提交清理后的项目结构")
    print()

    log_info("如需回滚，请使用 git reset 或 git checkout")

if __name__ == "__main__":
    try:
        cleanup_root()
    except Exception as e:
        log_error(f"清理失败: {e}")
        import traceback
        traceback.print_exc()
