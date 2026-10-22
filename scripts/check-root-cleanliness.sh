#!/usr/bin/env bash
# 铁律 28：根目录与文件归位规范检查
#
# 扫描项目根目录，发现非白名单文件则失败。
# 白名单定义见 .trae/rules/project_rules.md「铁律 28 详解：根目录与文件归位规范」。
#
# 用法：bash scripts/check-root-cleanliness.sh
# 退出码：0=通过，1=发现非法文件

set -euo pipefail

# 切到 git 仓库根目录（脚本可能在子目录被调用）
ROOT="$(git rev-parse --show-toplevel 2>/dev/null || pwd)"
cd "$ROOT"

# 根目录白名单（精确文件名或通配模式）
# 新增根目录文件时，如属项目级核心文件，可追加到此白名单；
# 否则必须归位到 scripts/、scripts/archive/、sbom/、tests/fixtures/ 等目录。
ALLOW_PATTERNS=(
    'Cargo.toml'
    'Cargo.lock'
    'build.rs'
    'rust-toolchain.toml'
    'clippy.toml'
    'deny.toml'
    'cargo-deny.toml'
    'README.md'
    # README.en.md — plan25 B2-4 交付的英文版 README，与中文版互链（见 docs/plans/plan25.md）
    'README.en.md'
    'CHANGELOG.md'
    'CONTRIBUTING.md'
    # CONTRIBUTING.en.md — plan25 B2-5 交付的英文贡献指南，与中文版互链（见 docs/plans/plan25.md）
    'CONTRIBUTING.en.md'
    # AGENTS.md — ZCode/AI agent 项目指令文件（等同 CONTRIBUTING，自动加载）
    'AGENTS.md'
    'LICENSE'
    'FAQ.md'
    'INSTALL.md'
    'QUICKSTART.md'
    'SECURITY.md'
    'CODE_OF_CONDUCT.md'
    'AUTHORS'
    'TRADEMARK.md'
    '_typos.toml'
    'justfile'
    'mkdocs.yml'
    '.gitignore'
    '.dockerignore'
    'Dockerfile'
    'docker-compose.yml'
    # 前端 dashboard 配置（与 dashboard/ 目录同级的 npm 清单）
    'package.json'
    'package-lock.json'
    # benchmark 引用的数据文件（硬编码相对路径，暂留根目录）
    'test_data_*'
    # benchmark 结果输出（非入库，本地参考）
    'sm_crypto_bench_result.txt'
    # KNN SQL↔VectorSearch 对拍输出（plan66 KNN 批 bench 产物；
    # 同 sm_crypto_bench_result 先例：非入库，本地参考）
    'pks_bench.out'
    'pks_bench_result.txt'
    'pg_bench_result.txt'
    # 测试进度跟踪文档（活跃工作文档）
    'test-willing.md'
    # llm.txt — LLM 友好的项目导览（根目录便于发现）
    'llm.txt'
    # 一次性本地调试脚本（历史保留，非核心）
    'read_db.js'
    'read_db2.js'
    'pks.toml.bak'
)

# 判断文件名是否匹配白名单
matches_whitelist() {
    local fname="$1"
    for pat in "${ALLOW_PATTERNS[@]}"; do
        # shellcheck disable=SC2254  # case 通配是预期行为
        case "$fname" in
            $pat) return 0 ;;
        esac
    done
    return 1
}

# 判断路径是否被 .gitignore 忽略（运行时产物如 saga_journal_*.jsonl、test_*.wal）。
# 这类文件不应触发铁律 28——它们已被忽略，只是暂存在本地工作树。
#
# 性能注记：根目录曾堆积 780 个运行时产物（.profraw/.wal/.log/.pksb 等），
# 旧的逐文件 `git check-ignore` 在 Windows 上每次起一个子进程，合计约 6 分钟，
# 会把 pre-commit 钩子顶过 CI/工具超时。改为：先收集全部根目录条目，用
# **一次** `git check-ignore --stdin -z` 批量判定，耗时降至毫秒级，语义不变。
declare -A GITIGNORED_MAP=()
_root_entries=()
while IFS= read -r -d '' p; do
    _root_entries+=("$p")
done < <(find . -maxdepth 1 -mindepth 1 -print0)

if [ "${#_root_entries[@]}" -gt 0 ]; then
    while IFS= read -r -d '' ig; do
        GITIGNORED_MAP["$ig"]=1
    done < <(printf '%s\0' "${_root_entries[@]}" \
        | git check-ignore --stdin -z 2>/dev/null || true)
fi

is_gitignored() {
    [ -n "${GITIGNORED_MAP[$1]:-}" ]
}

illegal_files=()

# 遍历根目录下的普通文件（不含子目录、不含隐藏目录内容）
while IFS= read -r -d '' fpath; do
    # 跳过被 .gitignore 忽略的运行时产物（saga 日志、*.wal、编译输出等）
    if is_gitignored "$fpath"; then
        continue
    fi

    # git 仓库元数据（主仓 .git 目录 / worktree gitdir 链接文件）合法，跳过
    #（worktree 场景：toplevel 下 `.git` 是指向主仓 gitdir 的普通文件，
    #  非铁律 28 管辖的归位对象——2026-10-16 worktree 提交被误拦实锚）。
    if [ "$(basename "$fpath")" = ".git" ]; then
        continue
    fi
    fname="$(basename "$fpath")"
    if ! matches_whitelist "$fname"; then
        illegal_files+=("$fname")
    fi
done < <(find . -maxdepth 1 -type f -not -name '.*' -print0)

# 单独检查隐藏文件（仅允许 .gitignore 和工具配置文件）
# .unimplemented-ignore 是 check-unimplemented.sh 的白名单配置（同 .gitignore 惯例）
while IFS= read -r -d '' fpath; do
    if is_gitignored "$fpath"; then
        continue
    fi

    # worktree gitdir 链接文件（同上主循环注记）
    if [ "$(basename "$fpath")" = ".git" ]; then
        continue
    fi
    fname="$(basename "$fpath")"
    case "$fname" in
        .gitignore|.dockerignore|.unimplemented-ignore) ;;  # 允许
        *) illegal_files+=("$fname") ;;
    esac
done < <(find . -maxdepth 1 -type f -name '.*' -print0)

# 检查根目录下的目录（允许标准项目目录）
while IFS= read -r -d '' dpath; do
    if is_gitignored "$dpath"; then
        continue
    fi
    dname="$(basename "$dpath")"
    case "$dname" in
        # 标准Rust项目目录（crates — Plan34 workspace 成员 crate 目录，cargo 标准布局）
        src|tests|benches|examples|docs|scripts|crates) ;;  # 核心项目目录
        # 开发相关目录
        dashboard|node_modules|fuzz|memory|plans|plugins|questions|sbom|sdk|shaders|target) ;;  # 开发目录
        # 部署相关目录（Helm chart + K8s manifests + Docker compose）
        deploy) ;;  # 部署目录
        # benchmark / 测试 fixture 目录（已入库的辅助数据目录）
        benchmarks|proptest-regressions|test_fixtures) ;;  # 测试/性能数据目录
        # corpus — SLT 黄金语料根目录（外部 tarball 不入库，/corpus/ 由 .gitignore 挡；
        # 内部转换语料 pg-regress-slt/ 经 .gitignore 例外入库，plan41 W1-2d）
        corpus) ;;
        # 配置目录
        config|.cargo|.github|.trae|.claude|.zcode) ;;  # 配置目录
        *) illegal_files+=("$dname/") ;;
    esac
done < <(find . -maxdepth 1 -type d -not -name '.*' -not -name '.' -not -name '.git' -print0)

if [ "${#illegal_files[@]}" -gt 0 ]; then
    echo "::error::根目录存在非法文件（铁律 28），必须归位到对应目录："
    echo "  一次性补丁脚本    → scripts/archive/"
    echo "  通用工具脚本      → scripts/"
    echo "  SBOM 物料清单     → sbom/"
    echo "  测试 fixture 数据 → tests/fixtures/"
    echo "  编译产物/覆盖率   → target/ 或加入 .gitignore"
    echo ""
    echo "非法文件列表："
    for f in "${illegal_files[@]}"; do
        echo "  - $f"
    done
    echo ""
    echo "白名单见 .trae/rules/project_rules.md「铁律 28 详解」。"
    exit 1
fi

echo "✓ 根目录整洁（铁律 28 通过）"
