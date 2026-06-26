# code_quality_check.ps1 - PKS-DB 代码质量反模式检测（铁律 18 CI 门禁）
#
# 检测内容：
#   1. 硬编码插件名称（应该从 Registry 动态获取）
#   2. 路径处理重复逻辑（应该提取公共函数）
#   3. 恢复/保存逻辑不对称（load 后应该有对应 save 调用）
#   4. 无意义探针 key 写入（启动时不应该污染数据）
#
# 用法:
#   pwsh scripts/code_quality_check.ps1 -Check all -TargetDir src
#   pwsh scripts/code_quality_check.ps1 -Check hardcoded -TargetDir src
#   pwsh scripts/code_quality_check.ps1 -Check path-logic -TargetDir src/entity
#

param(
    [Parameter(Mandatory=$true)]
    [ValidateSet("all", "hardcoded", "path-logic", "persist-async", "probe-key")]
    [string]$Check,

    [Parameter(Mandatory=$true)]
    [string]$TargetDir
)

$ErrorActionPreference = "Stop"

# ===========================================================================
# 全局配置
# ===========================================================================
$SCRIPT_DIR = Split-Path -Parent $MyInvocation.MyCommand.Path
$PROJECT_ROOT = Split-Path -Parent $SCRIPT_DIR
$TARGET_PATH = Join-Path $PROJECT_ROOT $TargetDir

$EXIT_CODE = 0
$TOTAL_ISSUES = 0

Write-Host "========================================"  -ForegroundColor Cyan
Write-Host "PKS-DB 代码质量反模式检测" -ForegroundColor Cyan
Write-Host "========================================"  -ForegroundColor Cyan
Write-Host "Target: $TARGET_PATH"
Write-Host ""

# ===========================================================================
# 检测工具函数
# ===========================================================================
function Search-RustPattern {
    param(
        [string]$Pattern,
        [string]$PatternName,
        [string]$Severity = "WARN",
        [int]$Threshold = 5
    )

    Write-Host "[$PatternName] 正在检测: $Pattern" -ForegroundColor Gray

    $matches = Get-ChildItem -Path $TARGET_PATH -Filter "*.rs" -Recurse -ErrorAction SilentlyContinue |
        Select-String -Pattern $Pattern

    if ($matches.Count -gt $Threshold) {
        Write-Host "  FAIL: 发现 $($matches.Count) 处匹配，超过阈值 $Threshold" -ForegroundColor Red
        foreach ($m in $matches | Select-Object -First 10) {
            Write-Host "    $($m.Path):$($m.LineNumber)"
            Write-Host "      $($m.Line.Trim())" -ForegroundColor DarkGray
        }
        if ($matches.Count -gt 10) {
            Write-Host "    ... 还有 $($matches.Count - 10) 处未显示" -ForegroundColor DarkGray
        }
        $script:TOTAL_ISSUES += $matches.Count
        $script:EXIT_CODE = 1
    } else {
        Write-Host "  PASS: $($matches.Count) 处，在阈值 $Threshold 内" -ForegroundColor Green
    }
    Write-Host ""
}

# ===========================================================================
# 1. 硬编码插件名称检测
# ===========================================================================
function Check-HardcodedPluginNames {
    Write-Host "[1/4] 🔍 检测硬编码插件名称" -ForegroundColor Yellow
    Write-Host "规则：插件名称不应硬编码，应从 PluginRegistry 动态获取"
    Write-Host ""

    $patterns = @(
        @{ Pattern = '"protocol:pks\.dsqp"'; Name = "DSQP protocol 硬编码" },
        @{ Pattern = '"storage:pks\.bitcask"'; Name = "Bitcask storage 硬编码" },
        @{ Pattern = '"storage:pks\.pax"'; Name = "PAX storage 硬编码" },
        @{ Pattern = '"security:pks\.sm_crypto"'; Name = "Crypto security 硬编码" }
    )

    $totalMatches = 0
    foreach ($p in $patterns) {
        $matches = Get-ChildItem -Path $TARGET_PATH -Filter "*.rs" -Recurse -ErrorAction SilentlyContinue |
            Select-String -Pattern $p.Pattern
        $totalMatches += $matches.Count
        if ($matches.Count -gt 0) {
            Write-Host "  WARN: $($p.Name) 发现 $($matches.Count) 处硬编码" -ForegroundColor Yellow
            foreach ($m in $matches | Select-Object -First 5) {
                Write-Host "    $($m.Path):$($m.LineNumber)"
            }
        }
    }

    if ($totalMatches -gt 0) {
        Write-Host ""
        Write-Host "  建议：在 PluginRegistry 中实现 export_flags() 方法，动态生成配置快照" -ForegroundColor Cyan
        $script:TOTAL_ISSUES += $totalMatches
    } else {
        Write-Host "  PASS: 未发现硬编码插件名称" -ForegroundColor Green
    }
    Write-Host ""
}

# ===========================================================================
# 2. 路径处理重复逻辑检测
# ===========================================================================
function Check-PathLogicDuplication {
    Write-Host "[2/4] 🔍 检测路径处理重复逻辑" -ForegroundColor Yellow
    Write-Host "规则：多层嵌套路径处理应提取公共函数，避免每处都做同样判断"
    Write-Host ""

    $patterns = @(
        @{ Pattern = 'match .*parent\(\)'; Threshold = 3; Name = "重复的 parent() 匹配" },
        @{ Pattern = 'match .*is_file|match .*is_dir'; Threshold = 3; Name = "重复的 is_file/is_dir 匹配" },
        @{ Pattern = 'if .*is_some\(\)|if .*is_none\(\)'; Threshold = 5; Name = "过多 Option 判断（建议用 if let）" }
    )

    foreach ($p in $patterns) {
        Search-RustPattern -Pattern $p.Pattern -PatternName $p.Name -Threshold $p.Threshold
    }
}

# ===========================================================================
# 3. 持久化不对称检测
# ===========================================================================
function Check-PersistenceAsymmetry {
    Write-Host "[3/4] 🔍 检测持久化不对称" -ForegroundColor Yellow
    Write-Host "规则：save_entity_graph 调用次数应该与 load_entity_graph 大致匹配"
    Write-Host ""

    $saveCount = (Get-ChildItem -Path $TARGET_PATH -Filter "*.rs" -Recurse -ErrorAction SilentlyContinue |
        Select-String -Pattern "save_entity_graph").Count
    $loadCount = (Get-ChildItem -Path $TARGET_PATH -Filter "*.rs" -Recurse -ErrorAction SilentlyContinue |
        Select-String -Pattern "load_entity_graph").Count

    Write-Host "  save_entity_graph 调用次数: $saveCount"
    Write-Host "  load_entity_graph 调用次数: $loadCount"

    if ([Math]::Abs($saveCount - $loadCount) -gt 2) {
        Write-Host "  WARN: 持久化逻辑不对称，差异超过 2 次" -ForegroundColor Yellow
        Write-Host "  建议：检查 load 后是否需要触发 save，或者行为是否一致" -ForegroundColor Cyan
        $script:TOTAL_ISSUES += [Math]::Abs($saveCount - $loadCount)
    } else {
        Write-Host "  PASS: 持久化逻辑对称" -ForegroundColor Green
    }
    Write-Host ""
}

# ===========================================================================
# 4. 无意义探针 key 检测
# ===========================================================================
function Check-ProbeKeyPollution {
    Write-Host "[4/4] 🔍 检测无意义探针 key 写入" -ForegroundColor Yellow
    Write-Host "规则：启动时不应该写入 __startup_probe__ 这类无意义 key 污染数据库"
    Write-Host ""

    $matches = Get-ChildItem -Path $TARGET_PATH -Filter "*.rs" -Recurse -ErrorAction SilentlyContinue |
        Select-String -Pattern "__startup_probe__|probing.*key|probe.*key"

    if ($matches.Count -gt 0) {
        Write-Host "  WARN: 发现启动探针 key，共 $($matches.Count) 处" -ForegroundColor Yellow
        foreach ($m in $matches) {
            Write-Host "    $($m.Path):$($m.LineNumber)"
        }
        Write-Host ""
        Write-Host "  建议：仅在首次初始化时写入探针，或提供专用的健康检查接口" -ForegroundColor Cyan
        $script:TOTAL_ISSUES += $matches.Count
        $script:EXIT_CODE = 1
    } else {
        Write-Host "  PASS: 未发现启动探针 key 污染" -ForegroundColor Green
    }
    Write-Host ""
}

# ===========================================================================
# 主逻辑
# ===========================================================================
switch ($Check) {
    "all" {
        Check-HardcodedPluginNames
        Check-PathLogicDuplication
        Check-PersistenceAsymmetry
        Check-ProbeKeyPollution
    }
    "hardcoded" {
        Check-HardcodedPluginNames
    }
    "path-logic" {
        Check-PathLogicDuplication
    }
    "persist-async" {
        Check-PersistenceAsymmetry
    }
    "probe-key" {
        Check-ProbeKeyPollution
    }
}

Write-Host "========================================"  -ForegroundColor Cyan
Write-Host "检测完成" -ForegroundColor Cyan
Write-Host "========================================"  -ForegroundColor Cyan

if ($TOTAL_ISSUES -gt 0) {
    Write-Host "发现潜在问题: $TOTAL_ISSUES 个" -ForegroundColor Red
    Write-Host ""
    Write-Host "提示：这是 WARN 级别门禁，不会直接阻断提交" -ForegroundColor Cyan
    Write-Host "目的是帮助开发者发现可改进的代码结构，而非强制纠错"
} else {
    Write-Host "🎉 未发现明显代码质量问题" -ForegroundColor Green
}
Write-Host ""

exit 0  # 注意：此脚本目前只做提示，不阻断 CI（可后续升级为 BLOCKER）
