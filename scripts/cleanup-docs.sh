#!/bin/bash
# PKS-DB 文档清理脚本
# 自动整理和清理项目文档

set -e

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(dirname "$SCRIPT_DIR")"
DOCS_DIR="$PROJECT_ROOT/docs"

# 颜色输出
GREEN='\033[0;32m'
RED='\033[0;31m'
YELLOW='\033[1;33m'
NC='\033[0m'

log_info() {
    echo -e "${GREEN}[INFO]${NC} $1"
}

log_warn() {
    echo -e "${YELLOW}[WARN]${NC} $1"
}

log_error() {
    echo -e "${RED}[ERROR]${NC} $1"
}

# 创建清理目录结构
setup_directories() {
    log_info "创建目录结构..."

    cd "$DOCS_DIR"

    mkdir -p archive/{important,performance,reports}
    mkdir -p to-delete

    log_info "目录创建完成"
}

# 移动临时开发记录到删除目录
move_temp_files() {
    log_info "移动临时开发记录..."

    local temp_files=(
        "20260701bug.md"
        "bug-fix-multi-insert-2026-07-11.md"
        "cache-strategy-analysis.md"
        "ddl-implementation-summary-2026-07-11.md"
        "deepseek.md"
        "deepseek2.md"
        "deepseek3.md"
        "deepseek4.md"
        "launch-hardening-2026-07-12.md"
        "pattern-cache-implementation-summary.md"
        "pattern-cache-optimization.md"
        "session-summary-2026-07-11.md"
        "rust项目日常命令.md"
        "unified-cache-strategy-summary.md"
        "thinking.md"
        "todo.md"
    )

    for file in "${temp_files[@]}"; do
        if [ -f "$file" ]; then
            mv "$file" to-delete/
            log_info "  移动: $file"
        fi
    done
}

# 移动过时计划到删除目录
move_old_plans() {
    log_info "移动过时计划..."

    local old_plans=(
        "ROADMAP1.md"
        "plan-datafusion-integration.md"
        "plan23-embedding-plugin.md"
    )

    # 移动 plan15-* 和 plan23-* 文件
    for file in plan15-*.md plan23-*.md; do
        if [ -f "$file" ]; then
            mv "$file" to-delete/
            log_info "  移动: $file"
        fi
    done

    for file in "${old_plans[@]}"; do
        if [ -f "$file" ]; then
            mv "$file" to-delete/
            log_info "  移动: $file"
        fi
    done
}

# 移动重复内容到删除目录
move_duplicates() {
    log_info "移动重复内容..."

    # 删除 feature-inventory 和 test-scenarios 目录（与 features/ 和 operations/ 重复）
    if [ -d "feature-inventory" ]; then
        mv feature-inventory to-delete/
        log_info "  移动: feature-inventory/"
    fi

    if [ -d "test-scenarios" ]; then
        mv test-scenarios to-delete/
        log_info "  移动: test-scenarios/"
    fi

    # 删除重复的 install.md
    if [ -f "install.md" ]; then
        mv install.md to-delete/
        log_info "  移动: install.md"
    fi
}

# 整理 archive 目录
organize_archive() {
    log_info "整理 archive 目录..."

    cd archive

    # 创建子目录
    mkdir -p important performance reports

    # 移动重要归档
    mv ARCHITECTURE_OPTIMIZATION.md important/ 2>/dev/null || true
    mv FIX_PLAN_CROSS_VALIDATION*.md important/ 2>/dev/null || true
    mv implementation_plan_v2.1_v3.0.md important/ 2>/dev/null || true

    # 移动性能优化文档
    mv embedded_perf_opt*.md performance/ 2>/dev/null || true
    mv performance_optimization*.md performance/ 2>/dev/null || true
    mv hnsw_optimization_report.md performance/ 2>/dev/null || true

    # 移动单数字文件（1.md - 12.md）到删除目录
    for i in {1..12}; do
        mv "${i}.md" ../to-delete/ 2>/dev/null || true
        mv "q${i}.md" ../to-delete/ 2>/dev/null || true
    done

    # 移动其他临时文件
    mv option.md ../to-delete/ 2>/dev/null || true
    mv FIX_TASKS.md ../to-delete/ 2>/dev/null || true
    mv refactor-backlog*.md ../to-delete/ 2>/dev/null || true
    mv UNFIXED_ISSUES.md ../to-delete/ 2>/dev/null || true

    # 移动报告
    mv *.md reports/ 2>/dev/null || true

    cd ..
}

# 移动研究草稿到删除目录
move_research_drafts() {
    log_info "移动研究草稿..."

    cd research

    local drafts=(
        "emdb.md"
        "emdb优化.md"
        "gmsm_go_asm_analysis.md"
        "sm_perf_comparison.md"
        "sm3_optimization_research.md"
        "rust_asm_crypto_research.md"
    )

    for file in "${drafts[@]}"; do
        if [ -f "$file" ]; then
            mv "$file" ../to-delete/
            log_info "  移动: research/$file"
        fi
    done

    cd ..
}

# 整理代码质量文档
organize_code_quality() {
    log_info "整理代码质量文档..."

    # 保留重要文档，移动过程文档
    cd code-quality

    # 保留最终报告
    local keep_files=(
        "CODE_QUALITY_SUMMARY.md"
        "SOURCE_CODE_AUDIT.md"
    )

    # 移动其他文件
    for file in *.md; do
        local keep=false
        for kf in "${keep_files[@]}"; do
            if [ "$file" = "$kf" ]; then
                keep=true
                break
            fi
        done

        if [ "$keep" = false ]; then
            mv "$file" ../archive/reports/ 2>/dev/null || true
        fi
    done

    cd ..
}

# 整理 reports 目录
organize_reports() {
    log_info "整理测试报告..."

    # 将所有报告移到 archive/reports（保留重要报告）
    cd reports

    # 保留最终汇总报告
    local keep_files=(
        "BUG_HUNTING_FINAL_SUMMARY.md"
        "FINAL_DEPLOYMENT_SUMMARY.md"
        "FINAL_SYSTEM_VERIFICATION_REPORT.md"
        "PROJECT_DEPLOYMENT_READINESS.md"
        "TESTING_COMPLETION_REPORT.md"
    )

    # 移动其他报告
    for file in *.md; do
        local keep=false
        for kf in "${keep_files[@]}"; do
            if [ "$file" = "$kf" ]; then
                keep=true
                break
            fi
        done

        if [ "$keep" = false ]; then
            mv "$file" ../archive/reports/ 2>/dev/null || true
        fi
    done

    cd ..
}

# 删除临时文件
cleanup_temp_files() {
    log_info "删除临时文件..."

    cd "$DOCS_DIR"

    # 删除 to-delete 目录
    if [ -d "to-delete" ]; then
        log_warn "准备删除 to-delete 目录（$(find to-delete -type f | wc -l) 个文件）"
        read -p "确认删除? (y/N): " confirm

        if [ "$confirm" = "y" ] || [ "$confirm" = "Y" ]; then
            rm -rf to-delete
            log_info "  已删除 to-delete 目录"
        else
            log_warn "  跳过删除，保留在 to-delete 目录"
        fi
    fi
}

# 生成清理报告
generate_report() {
    log_info "生成清理报告..."

    echo ""
    echo "==================================="
    echo "   文档清理报告"
    echo "==================================="
    echo ""

    # 统计文档数量
    local total_docs=$(find "$DOCS_DIR" -name "*.md" -type f | wc -l)
    local archive_docs=$(find "$DOCS_DIR/archive" -name "*.md" -type f | wc -l)
    local to_delete_docs=$(find "$DOCS_DIR/to-delete" -name "*.md" -type f 2>/dev/null | wc -l)

    echo "📊 文档统计"
    echo "  总文档数: $total_docs"
    echo "  归档文档: $archive_docs"
    echo "  待删除: $to_delete_docs"
    echo ""

    # 列出核心文档
    echo "✅ 核心文档"
    ls -1 "$DOCS_DIR"/*.md 2>/dev/null | head -10
    echo ""

    # 列出归档文档
    echo "📦 归档文档"
    ls -1 "$DOCS_DIR/archive"/**/*.md 2>/dev/null | head -10
    echo ""

    # 检查文档结构
    echo "📂 文档结构"
    echo "  deep-dive/: $(find "$DOCS_DIR/deep-dive" -name "*.md" 2>/dev/null | wc -l) 个文档"
    echo "  operations/: $(find "$DOCS_DIR/operations" -name "*.md" 2>/dev/null | wc -l) 个文档"
    echo "  features/: $(find "$DOCS_DIR/features" -name "*.md" 2>/dev/null | wc -l) 个文档"
    echo "  storage/: $(find "$DOCS_DIR/storage" -name "*.md" 2>/dev/null | wc -l) 个文档"
    echo "  search/: $(find "$DOCS_DIR/search" -name "*.md" 2>/dev/null | wc -l) 个文档"
}

# 主函数
main() {
    log_info "开始文档清理..."

    # 检查目录
    if [ ! -d "$DOCS_DIR" ]; then
        log_error "文档目录不存在: $DOCS_DIR"
        exit 1
    fi

    # 创建备份
    log_info "创建备份..."
    cp -r "$DOCS_DIR" "$DOCS_DIR.backup"
    log_info "备份已创建: $DOCS_DIR.backup"

    # 执行清理
    setup_directories
    move_temp_files
    move_old_plans
    move_duplicates
    organize_archive
    move_research_drafts
    organize_code_quality
    organize_reports

    # 询问是否删除
    cleanup_temp_files

    # 生成报告
    generate_report

    log_info "文档清理完成！"
    log_info "如需回滚，请运行: rm -rf docs && mv docs.backup docs"
}

# 执行
main "$@"
