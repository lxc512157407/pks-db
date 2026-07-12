#!/bin/bash
# PKS-DB 项目根目录清理脚本
# 清理临时文件、测试输出、编译缓存等垃圾文件

set -e

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(dirname "$SCRIPT_DIR")"

# 颜色输出
GREEN='\033[0;32m'
RED='\033[0;31m'
YELLOW='\033[1;33m'
BLUE='\033[0;34m'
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

log_step() {
    echo -e "${BLUE}[STEP]${NC} $1"
}

# 统计函数
print_size() {
    if [ -d "$1" ]; then
        du -sh "$1" 2>/dev/null || echo "N/A"
    elif [ -f "$1" ]; then
        du -h "$1" 2>/dev/null || echo "N/A"
    fi
}

cd "$PROJECT_ROOT"

log_info "开始清理项目根目录..."
echo ""

# 1. 清理变异测试输出
log_step "1. 清理变异测试输出"
if [ -d "mutants.out" ]; then
    SIZE=$(print_size "mutants.out")
    log_warn "  删除 mutants.out/ ($SIZE)"
    rm -rf mutants.out
fi

if [ -d "mutants.out.old" ]; then
    SIZE=$(print_size "mutants.out.old")
    log_warn "  删除 mutants.out.old/ ($SIZE)"
    rm -rf mutants.out.old
fi

# 2. 清理临时编译目录
log_step "2. 清理临时编译目录"
for dir in target-*; do
    if [ -d "$dir" ] && [ "$dir" != "target" ]; then
        SIZE=$(print_size "$dir")
        log_warn "  删除 $dir/ ($SIZE)"
        rm -rf "$dir"
    fi
done

# 3. 清理空目录
log_step "3. 清理空目录"
if [ -d "pattern_cache_test" ]; then
    if [ -z "$(ls -A pattern_cache_test)" ]; then
        log_warn "  删除空目录 pattern_cache_test/"
        rmdir pattern_cache_test
    else
        log_info "  保留 pattern_cache_test/ (非空)"
    fi
fi

# 4. 移动基准测试结果到正确位置
log_step "4. 整理基准测试结果"
if [ -f "sm_crypto_bench_result.txt" ]; then
    log_info "  移动 sm_crypto_bench_result.txt → benches/reports/"
    mv sm_crypto_bench_result.txt benches/reports/
fi

# 5. 归档代码审计报告
log_step "5. 归档代码审计报告"
if [ -d "code-audit-report" ]; then
    SIZE=$(print_size "code-audit-report")
    log_info "  移动 code-audit-report/ → docs/archive/reports/"
    mkdir -p docs/archive/reports
    mv code-audit-report docs/archive/reports/
fi

# 6. 归集重复检测报告
log_step "6. 归集重复检测报告"
if [ -d "report" ]; then
    SIZE=$(print_size "report")
    log_info "  移动 report/ → docs/archive/code-quality/"
    mkdir -p docs/archive/code-quality
    mv report docs/archive/code-quality/jscpd-report
fi

if [ -d "reports" ] && [ -d "reports/jscpd" ]; then
    log_info "  移动 reports/jscpd → docs/archive/code-quality/"
    mv reports/jscpd docs/archive/code-quality/
    rmdir reports 2>/dev/null || true
fi

# 7. 确认测试数据处理
log_step "7. 检查测试数据文件"
if [ -f "test_data_500w.txt" ]; then
    SIZE=$(print_size "test_data_500w.txt")
    log_warn "  发现大文件: test_data_500w.txt ($SIZE)"
    log_warn "  这是测试数据文件，请确认是否需要保留"
    log_warn "  如需删除，请手动运行: rm test_data_500w.txt"
fi

# 8. 清理其他临时文件
log_step "8. 清理其他临时文件"
find . -maxdepth 1 -type f \( -name "*.out" -o -name "*.old" -o -name "*.tmp" -o -name "*.bak" -o -name "*~" \) -delete 2>/dev/null || true

# 9. 清理 mutants.out 文件（如果存在）
if [ -f "mutants.out.log" ]; then
    rm -f mutants.out.log
    log_warn "  删除 mutants.out.log"
fi

# 生成报告
echo ""
log_info "清理完成！"
echo ""
echo "==================================="
echo "   项目根目录清理报告"
echo "==================================="
echo ""

# 统计清理结果
log_info "当前目录结构："
echo ""
echo ">> 编译输出"
du -sh target/ 2>/dev/null || echo "  target/ (标准编译目录，保留)"
echo ""
echo ">> 基准测试"
echo "  benches/reports/ - 基准测试报告"
echo ""
echo ">> 问题跟踪"
echo "  questions/ - 架构性问题待办"
echo ""
echo ">> 配置文件"
echo "  config/ - 配置文件模板"
echo ""
echo ">> 文档"
echo "  docs/ - 项目文档 (198个文档)"
echo ""

log_info "建议的后续操作："
echo "  1. 如果不需要 test_data_500w.txt，可手动删除"
echo "  2. 运行 git status 查看变更"
echo "  3. 提交清理后的项目结构"
echo ""

log_info "如需回滚，请使用 git reset 或 git checkout"
