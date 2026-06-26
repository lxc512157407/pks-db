# check-function-complexity.ps1 - 检测函数行数和圈复杂度（铁律 3）
#
# 检测内容：
#   1. 函数超过 50 行（铁律 3 强制要求）
#   2. 初步圈复杂度检测（过多 if/loop/match 嵌套）
#
# 用法:
#   pwsh scripts/check-function-complexity.ps1 -TargetDir src
#   pwsh scripts/check-function-complexity.ps1 -TargetDir src -MaxLines 100

param(
    [Parameter(Mandatory=$true)]
    [string]$TargetDir,

    [int]$MaxLines = 50,
    [int]$MaxBranches = 8
)

$ErrorActionPreference = "Stop"

# ===========================================================================
# 全局配置
# ===========================================================================
$SCRIPT_DIR = Split-Path -Parent $MyInvocation.MyCommand.Path
$PROJECT_ROOT = Split-Path -Parent $SCRIPT_DIR
$TARGET_PATH = Join-Path $PROJECT_ROOT $TargetDir

$EXIT_CODE = 0
$OVERSIZED_FNS = @()
$COMPLEX_FNS = @()

Write-Host "========================================"  -ForegroundColor Cyan
Write-Host "PKS-DB 函数复杂度检测（铁律 3）" -ForegroundColor Cyan
Write-Host "========================================"  -ForegroundColor Cyan
Write-Host "Target: $TARGET_PATH"
Write-Host "Max Lines: $MaxLines (铁律 3)"
Write-Host "Max Branches: $MaxBranches"
Write-Host ""

# ===========================================================================
# 主检测逻辑
# ===========================================================================
$rsFiles = Get-ChildItem -Path $TARGET_PATH -Filter "*.rs" -Recurse -ErrorAction SilentlyContinue

foreach ($file in $rsFiles) {
    $lines = Get-Content $file.FullName -Encoding UTF8
    $inFn = $false
    $fnName = ""
    $fnStartLine = 0
    $braceCount = 0
    $fnBranchCount = 0
    $fnCodeLines = @()

    for ($i = 0; $i -lt $lines.Count; $i++) {
        $line = $lines[$i]
        $trimmed = $line.Trim()

        # 跳过注释
        if ($trimmed.StartsWith("//") -or $trimmed.StartsWith("///") -or $trimmed.StartsWith("//!")) {
            continue
        }

        # 检测函数开始
        # 匹配: fn xxx(...), pub fn xxx(...), pub(crate) fn xxx(...)
        if (-not $inFn -and $trimmed -match '^(pub\s*(\([^)]+\)\s*)?fn\s+(\w+))' -or
            (-not $inFn -and $trimmed -match '^(unsafe\s+)?fn\s+(\w+)')) {
            $inFn = $true
            if ($matches.Count -ge 3) {
                $fnName = $matches[2]
            } elseif ($matches.Count -ge 2) {
                $fnName = $matches[1]
            } else {
                $fnName = "unknown"
            }
            $fnStartLine = $i + 1
            $braceCount = 0
            $fnBranchCount = 0
            $fnCodeLines = @()
            continue
        }

        if ($inFn) {
            # 统计代码行（跳过空行和宏定义）
            if (-not [string]::IsNullOrWhiteSpace($trimmed) -and
                -not $trimmed.StartsWith("#") -and
                -not $trimmed.StartsWith("[")) {
                $fnCodeLines += $line
            }

            # 统计分支数（简单的圈复杂度近似）
            if ($trimmed -match '^\s*(if|else\s+if|match|while|for|loop)\s+') {
                $fnBranchCount++
            }

            # 统计大括号
            $openBraces = ($trimmed.ToCharArray() | Where-Object { $_ -eq '{' }).Count
            $closeBraces = ($trimmed.ToCharArray() | Where-Object { $_ -eq '}' }).Count
            $braceCount += $openBraces
            $braceCount -= $closeBraces

            # 函数结束
            if ($braceCount -eq 0 -and $fnStartLine -ne $i + 1 -and $trimmed -match '^\s*\}') {
                $fnLinesCount = $fnCodeLines.Count

                # 检测超行函数
                if ($fnLinesCount -gt $MaxLines) {
                    $OVERSIZED_FNS += [PSCustomObject]@{
                        File = $file.Name
                        Path = $file.FullName
                        Function = $fnName
                        Line = $fnStartLine
                        Lines = $fnLinesCount
                        Branches = $fnBranchCount
                    }
                }

                # 检测复杂函数（分支过多）
                if ($fnBranchCount -gt $MaxBranches) {
                    $COMPLEX_FNS += [PSCustomObject]@{
                        File = $file.Name
                        Path = $file.FullName
                        Function = $fnName
                        Line = $fnStartLine
                        Branches = $fnBranchCount
                        Lines = $fnLinesCount
                    }
                }

                $inFn = $false
            }
        }
    }
}

# ===========================================================================
# 输出结果
# ===========================================================================
Write-Host "[1/2] 🔍 检测超过 $MaxLines 行的函数（铁律 3）" -ForegroundColor Yellow
Write-Host ""

if ($OVERSIZED_FNS.Count -gt 0) {
    Write-Host "FAIL: 发现 $($OVERSIZED_FNS.Count) 个函数超过 ${MaxLines} 行限制" -ForegroundColor Red
    Write-Host ""

    $OVERSIZED_FNS | Sort-Object Lines -Descending | Select-Object -First 20 | Format-Table -AutoSize -Property @(
        @{Name="文件"; Expression={$_.File}},
        @{Name="行号"; Expression={$_.Line}},
        @{Name="函数"; Expression={$_.Function}},
        @{Name="行数"; Expression={$_.Lines}}
    )

    if ($OVERSIZED_FNS.Count -gt 20) {
        Write-Host "... 还有 $($OVERSIZED_FNS.Count - 20) 个未显示" -ForegroundColor DarkGray
    }

    $EXIT_CODE = 1
} else {
    Write-Host "PASS: 所有函数均在 ${MaxLines} 行限制内" -ForegroundColor Green
}
Write-Host ""

Write-Host "[2/2] 🔍 检测圈复杂度超过 $MaxBranches 的函数" -ForegroundColor Yellow
Write-Host ""

if ($COMPLEX_FNS.Count -gt 0) {
    Write-Host "WARN: 发现 $($COMPLEX_FNS.Count) 个高复杂度函数（分支 > $MaxBranches）" -ForegroundColor Yellow
    Write-Host ""

    $COMPLEX_FNS | Sort-Object Branches -Descending | Select-Object -First 15 | Format-Table -AutoSize -Property @(
        @{Name="文件"; Expression={$_.File}},
        @{Name="行号"; Expression={$_.Line}},
        @{Name="函数"; Expression={$_.Function}},
        @{Name="分支数"; Expression={$_.Branches}}
    )

    if ($COMPLEX_FNS.Count -gt 15) {
        Write-Host "... 还有 $($COMPLEX_FNS.Count - 15) 个未显示" -ForegroundColor DarkGray
    }
    # 圈复杂度只做 WARN，不阻断（可后续优化）
} else {
    Write-Host "PASS: 所有函数圈复杂度在合理范围内" -ForegroundColor Green
}
Write-Host ""

Write-Host "========================================"  -ForegroundColor Cyan
Write-Host "检测完成" -ForegroundColor Cyan
Write-Host "========================================"  -ForegroundColor Cyan

$totalIssues = $OVERSIZED_FNS.Count + $COMPLEX_FNS.Count
if ($totalIssues -gt 0) {
    Write-Host "超行函数: $($OVERSIZED_FNS.Count) 个" -ForegroundColor Red
    Write-Host "高复杂度函数: $($COMPLEX_FNS.Count) 个" -ForegroundColor Yellow
    Write-Host ""
    Write-Host "提示：超过 50 行的函数建议拆分（铁律 3）" -ForegroundColor Cyan
} else {
    Write-Host "🎉 所有函数符合铁律 3 规范" -ForegroundColor Green
}
Write-Host ""

exit $EXIT_CODE
