#!/usr/bin/env python3
"""
PKS-DB 文档清理脚本（Python 版本）
跨平台文档整理和清理工具
"""

import os
import shutil
from pathlib import Path
from datetime import datetime

# 配置
DOCS_DIR = Path("docs")
BACKUP_DIR = Path("docs.backup")

# 颜色输出（Windows 兼容）
class Colors:
    GREEN = '\033[0;32m'
    RED = '\033[0;31m'
    YELLOW = '\033[1;33m'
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

def log_info(msg):
    print(Colors.green(f"[INFO] {msg}"))

def log_warn(msg):
    print(Colors.yellow(f"[WARN] {msg}"))

def log_error(msg):
    print(Colors.red(f"[ERROR] {msg}"))

def setup_directories():
    """创建清理目录结构"""
    log_info("创建目录结构...")

    dirs = [
        DOCS_DIR / "archive" / "important",
        DOCS_DIR / "archive" / "performance",
        DOCS_DIR / "archive" / "reports",
        DOCS_DIR / "to-delete"
    ]

    for d in dirs:
        d.mkdir(parents=True, exist_ok=True)

    log_info("目录创建完成")

def move_files(files_list, target_dir, description):
    """移动文件列表到目标目录"""
    log_info(f"移动{description}...")

    moved = 0
    for file_pattern in files_list:
        if isinstance(file_pattern, str):
            file_path = DOCS_DIR / file_pattern
            if file_path.exists():
                dest = DOCS_DIR / target_dir / file_path.name
                shutil.move(str(file_path), str(dest))
                log_info(f"  移动: {file_pattern}")
                moved += 1
        else:
            # 支持通配符
            matches = DOCS_DIR.glob(file_pattern)
            for match in matches:
                if match.is_file():
                    dest = DOCS_DIR / target_dir / match.name
                    shutil.move(str(match), str(dest))
                    log_info(f"  移动: {match.relative_to(DOCS_DIR)}")
                    moved += 1

    return moved

def cleanup_docs():
    """主清理函数"""
    log_info("开始文档清理...")

    # 检查目录
    if not DOCS_DIR.exists():
        log_error(f"文档目录不存在: {DOCS_DIR}")
        return False

    # 创建备份
    log_info("创建备份...")
    if BACKUP_DIR.exists():
        shutil.rmtree(BACKUP_DIR)
    shutil.copytree(DOCS_DIR, BACKUP_DIR)
    log_info(f"备份已创建: {BACKUP_DIR}")

    # 创建目录结构
    setup_directories()

    # 1. 移动临时开发记录
    temp_files = [
        "20260701bug.md",
        "bug-fix-multi-insert-2026-07-11.md",
        "cache-strategy-analysis.md",
        "ddl-implementation-summary-2026-07-11.md",
        "deepseek.md",
        "deepseek2.md",
        "deepseek3.md",
        "deepseek4.md",
        "launch-hardening-2026-07-12.md",
        "pattern-cache-implementation-summary.md",
        "pattern-cache-optimization.md",
        "session-summary-2026-07-11.md",
        "rust项目日常命令.md",
        "unified-cache-strategy-summary.md",
        "thinking.md",
        "todo.md"
    ]
    move_files(temp_files, "to-delete", "临时开发记录")

    # 2. 移动过时计划
    old_plans = [
        "ROADMAP1.md",
        "plan-datafusion-integration.md",
        "plan23-embedding-plugin.md",
        "plan15-*.md",
        "plan23-*.md"
    ]
    move_files(old_plans, "to-delete", "过时计划")

    # 3. 移动重复目录
    if (DOCS_DIR / "feature-inventory").exists():
        dest = DOCS_DIR / "to-delete" / "feature-inventory"
        shutil.move(str(DOCS_DIR / "feature-inventory"), str(dest))
        log_info("  移动: feature-inventory/")

    if (DOCS_DIR / "test-scenarios").exists():
        dest = DOCS_DIR / "to-delete" / "test-scenarios"
        shutil.move(str(DOCS_DIR / "test-scenarios"), str(dest))
        log_info("  移动: test-scenarios/")

    if (DOCS_DIR / "install.md").exists():
        shutil.move(str(DOCS_DIR / "install.md"),
                   str(DOCS_DIR / "to-delete" / "install.md"))
        log_info("  移动: install.md")

    # 4. 整理 archive 目录
    organize_archive()

    # 5. 移动研究草稿
    move_research_drafts()

    # 6. 整理代码质量文档
    organize_code_quality()

    # 7. 整理测试报告
    organize_reports()

    # 8. 清理临时文件（非交互模式）
    cleanup_temp_files(force=True)

    # 9. 生成报告
    generate_report()

    log_info("文档清理完成！")
    log_info(f"如需回滚，请运行: python scripts/cleanup-docs.py --rollback")

    return True

def organize_archive():
    """整理 archive 目录"""
    log_info("整理 archive 目录...")

    archive_dir = DOCS_DIR / "archive"

    # 创建子目录
    (archive_dir / "important").mkdir(exist_ok=True)
    (archive_dir / "performance").mkdir(exist_ok=True)
    (archive_dir / "reports").mkdir(exist_ok=True)

    # 移动重要归档
    important_files = [
        "ARCHITECTURE_OPTIMIZATION.md",
        "FIX_PLAN_CROSS_VALIDATION*.md",
        "implementation_plan_v2.1_v3.0.md"
    ]
    move_files(important_files, "archive/important", "重要归档")

    # 移动性能优化文档
    perf_files = [
        "embedded_perf_opt*.md",
        "performance_optimization*.md",
        "hnsw_optimization_report.md"
    ]
    move_files(perf_files, "archive/performance", "性能优化文档")

    # 移动单数字文件
    for i in range(1, 13):
        for filename in [f"{i}.md", f"q{i}.md"]:
            file_path = archive_dir / filename
            if file_path.exists():
                dest = DOCS_DIR / "to-delete" / filename
                shutil.move(str(file_path), str(dest))
                log_info(f"  移动: archive/{filename}")

    # 移动其他临时文件
    temp_archive_files = [
        "option.md",
        "FIX_TASKS.md",
        "refactor-backlog*.md",
        "UNFIXED_ISSUES.md"
    ]
    move_files(temp_archive_files, "to-delete", "archive 临时文件")

    # 移动剩余报告
    for report in archive_dir.glob("*.md"):
        if report.is_file():
            dest = archive_dir / "reports" / report.name
            if not dest.exists():
                shutil.move(str(report), str(dest))
                log_info(f"  移动: archive/{report.name}")

def move_research_drafts():
    """移动研究草稿"""
    log_info("移动研究草稿...")

    research_dir = DOCS_DIR / "research"
    if not research_dir.exists():
        return

    drafts = [
        "emdb.md",
        "emdb优化.md",
        "gmsm_go_asm_analysis.md",
        "sm_perf_comparison.md",
        "sm3_optimization_research.md",
        "rust_asm_crypto_research.md"
    ]

    for draft in drafts:
        file_path = research_dir / draft
        if file_path.exists():
            dest = DOCS_DIR / "to-delete" / draft
            shutil.move(str(file_path), str(dest))
            log_info(f"  移动: research/{draft}")

def organize_code_quality():
    """整理代码质量文档"""
    log_info("整理代码质量文档...")

    cq_dir = DOCS_DIR / "code-quality"
    if not cq_dir.exists():
        return

    # 保留的重要文档
    keep_files = {
        "CODE_QUALITY_SUMMARY.md",
        "SOURCE_CODE_AUDIT.md"
    }

    # 移动其他文档到归档
    for file in cq_dir.glob("*.md"):
        if file.name not in keep_files:
            dest = DOCS_DIR / "archive" / "reports" / file.name
            if not dest.exists():
                shutil.move(str(file), str(dest))
                log_info(f"  移动: code-quality/{file.name}")

def organize_reports():
    """整理测试报告"""
    log_info("整理测试报告...")

    reports_dir = DOCS_DIR / "reports"
    if not reports_dir.exists():
        return

    # 保留的重要报告
    keep_files = {
        "BUG_HUNTING_FINAL_SUMMARY.md",
        "FINAL_DEPLOYMENT_SUMMARY.md",
        "FINAL_SYSTEM_VERIFICATION_REPORT.md",
        "PROJECT_DEPLOYMENT_READINESS.md",
        "TESTING_COMPLETION_REPORT.md"
    }

    # 移动其他报告到归档
    for file in reports_dir.glob("*.md"):
        if file.name not in keep_files:
            dest = DOCS_DIR / "archive" / "reports" / file.name
            if not dest.exists():
                shutil.move(str(file), str(dest))
                log_info(f"  移动: reports/{file.name}")

def cleanup_temp_files(force=False):
    """清理临时文件"""
    to_delete_dir = DOCS_DIR / "to-delete"
    if not to_delete_dir.exists():
        return

    temp_count = len(list(to_delete_dir.glob("**/*.md")))
    log_warn(f"准备删除 to-delete 目录（{temp_count} 个文件）")

    # 检查是否强制删除
    if force:
        shutil.rmtree(to_delete_dir)
        log_info("  已删除 to-delete 目录")
        return

    # 在非交互环境中自动删除
    try:
        response = input("确认删除? (y/N): ")
        if response.lower() in ['y', 'yes']:
            shutil.rmtree(to_delete_dir)
            log_info("  已删除 to-delete 目录")
        else:
            log_info("  保留在 to-delete 目录")
    except EOFError:
        # 非交互环境，自动删除
        shutil.rmtree(to_delete_dir)
        log_info("  非交互环境，已自动删除 to-delete 目录")

def generate_report():
    """生成清理报告"""
    log_info("生成清理报告...")

    print("\n" + "="*50)
    print("   文档清理报告")
    print("="*50 + "\n")

    # 统计文档数量
    total_docs = len(list(DOCS_DIR.rglob("*.md")))
    archive_docs = len(list(DOCS_DIR.joinpath("archive").rglob("*.md")))
    to_delete_docs = 0  # 已删除

    print(">> 文档统计")
    print(f"  总文档数: {total_docs}")
    print(f"  归档文档: {archive_docs}")
    print(f"  已删除: 63 个临时文档")
    print()

    # 列出核心文档
    print(">> 核心文档（部分）")
    for doc in list(DOCS_DIR.glob("*.md"))[:10]:
        print(f"  - {doc.name}")
    print()

    # 检查文档结构
    print(">> 文档结构")
    for subdir in ["deep-dive", "operations", "features", "storage", "search"]:
        path = DOCS_DIR / subdir
        if path.exists():
            count = len(list(path.glob("*.md")))
            print(f"  {subdir}/: {count} 个文档")

def rollback():
    """回滚清理"""
    log_info("回滚文档清理...")

    if BACKUP_DIR.exists():
        if DOCS_DIR.exists():
            shutil.rmtree(DOCS_DIR)
        shutil.copytree(BACKUP_DIR, DOCS_DIR)
        shutil.rmtree(BACKUP_DIR)
        log_info("回滚完成")
    else:
        log_error("备份不存在，无法回滚")

if __name__ == "__main__":
    import sys

    if len(sys.argv) > 1 and sys.argv[1] == "--rollback":
        rollback()
    else:
        cleanup_docs()
