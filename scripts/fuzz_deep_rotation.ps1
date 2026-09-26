# pks-db fuzz 深跑轮换（plan41 深度化，2026-09-25 接线）
#
# 背景：夜巡 fuzz 每靶仅 180~300s 冒烟（回归绊网），CI 周日深跑 90min/靶但只覆盖
# 32 靶旧名单。本脚本把 38 靶分 7 主题 cohort，按星期轮换深跑（默认 40min/靶），
# corpus 持久在 fuzz/corpus/<target>/（夜巡冒烟 + 本深跑 + CI artifact 三线接力）。
#
# 定位：由 benches/tasks.json 的 fuzz_deep 组以任务方式调用（Run-Guarded 落
# task_logs + 退出码上报 failures 台账）。也可手动：
#   powershell -NoProfile -File scripts/fuzz_deep_rotation.ps1              # 按今天星期选 cohort
#   powershell -NoProfile -File scripts/fuzz_deep_rotation.ps1 -ListOnly    # 只打印选择不执行
#   powershell -NoProfile -File scripts/fuzz_deep_rotation.ps1 -CohortName wed_pax
#
# 退出码：0=全靶跑完；非 0=某靶 libFuzzer 崩溃（立即停剩余靶，crash-* 落 fuzz/ 目录）。
# 门：空闲内存 <12GB 直接退出 0（best-effort，不与夜巡其他批次抢内存）。
# ⚠️ 铁律：本脚本被 Invoke-Expression 调用——命令字符串禁裸 exit 由 tasks.json 侧
# 保证（本文件是 -File 调用的独立进程，进程退出码自然成为 $LASTEXITCODE，无此问题）。

param(
    [string]$CohortName = '',
    [switch]$ListOnly
)

$ErrorActionPreference = 'SilentlyContinue'
$repoRoot = Split-Path -Parent $PSScriptRoot
$cohortsFile = Join-Path $repoRoot 'benches\fuzz_cohorts.json'

if (-not (Test-Path $cohortsFile)) {
    Write-Host "FATAL: $cohortsFile not found"
    exit 1
}
$conf = Get-Content $cohortsFile -Raw -Encoding UTF8 | ConvertFrom-Json

# cohort 选择：显式 -CohortName > 星期几映射（Monday→mon_* ... Sunday→sun_*）
if (-not $CohortName) {
    $map = @{ Monday='mon'; Tuesday='tue'; Wednesday='wed'; Thursday='thu'; Friday='fri'; Saturday='sat'; Sunday='sun' }
    $prefix = $map[(Get-Date).DayOfWeek.ToString()]
    $CohortName = (@($conf.PSObject.Properties.Name) | Where-Object { $_ -like "$prefix*" -and $_ -notlike '_*' } | Select-Object -First 1)
}
if (-not $CohortName -or -not $conf.$CohortName) {
    Write-Host "FATAL: cohort not resolved (CohortName='$CohortName')"
    exit 1
}

# fuzz_env 三件套 + VS ASan PATH（与 nightly_watch.ps1 Invoke-GroupSetup 'fuzz_env' 同配方：
# [env] 表对 cargo 自身 profile 解析无效，真实 env 才压得住根 release 的 lto=true）
$env:CARGO_PROFILE_RELEASE_LTO = "false"
$env:CARGO_PROFILE_RELEASE_STRIP = "none"
$env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = "16"
$vsBin = 'C:/Program Files/Microsoft Visual Studio/18/Insiders/VC/Tools/MSVC/14.51.36231/bin/Hostx64/x64'
if ($env:PATH -notlike "*$vsBin*") { $env:PATH = "$env:PATH;$vsBin" }
$env:CARGO_BUILD_JOBS = 4

$budget = if ($conf._per_target_seconds) { $conf._per_target_seconds } else { 2400 }
$targets = @($conf.$CohortName.targets)

Write-Host ("fuzz_deep cohort={0} targets={1} budget={2}s/target date={3}" -f $CohortName, $targets.Count, $budget, (Get-Date -Format 'yyyy-MM-dd ddd'))

if ($ListOnly) {
    $targets | ForEach-Object { Write-Host ("  - {0} {1}" -f $_.name, $(if ($_.dict) { "dict=$($_.dict)" } else { '' })) }
    exit 0
}

$freeGb = (Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory / 1MB
if ($freeGb -lt 12) {
    Write-Host ("fuzz_deep skip: free {0}GB < 12GB" -f [math]::Round($freeGb, 1))
    exit 0
}

Set-Location (Join-Path $repoRoot 'fuzz')
$fail = 0
foreach ($t in $targets) {
    $name = $t.name
    $corpusDir = "corpus/$name"
    New-Item -ItemType Directory -Force -Path $corpusDir | Out-Null
    $before = @(Get-ChildItem $corpusDir -File).Count
    # 双语料目录：corpus/（可写增量）+ seeds/（SLT 抽取只读源，存在才挂）
    $dirs = @("$corpusDir")
    if (Test-Path "seeds/$name") { $dirs = @("$corpusDir", "seeds/$name") }
    $dirArgs = $dirs -join ' '
    $dictArg = ''
    if ($t.dict -and (Test-Path $t.dict)) { $dictArg = "-dict=$($t.dict)" }
    Write-Host ("=== {0} start: {1} (corpus {2} files)" -f $name, (Get-Date -Format HH:mm:ss), $before)
    $ErrorActionPreference = 'Continue'
    Invoke-Expression "cargo +nightly fuzz run $name $dirArgs -- -max_total_time=$budget $dictArg -timeout=25 -print_final_stats=1 2>&1" | Tee-Object -Variable fuzzOut | Out-Null
    $ErrorActionPreference = 'SilentlyContinue'
    $ec = $LASTEXITCODE
    $after = @(Get-ChildItem $corpusDir -File).Count
    Write-Host ("=== {0} exit={1} corpus {2}->{3} files" -f $name, $ec, $before, $after)
    if ($ec -ne 0) {
        $fail = $ec
        Write-Host "fuzz_deep ABORT: $name crashed (exit $ec) - crash artifacts in fuzz/, see task log"
        break
    }
    Start-Sleep -Seconds 5
}

Write-Host ("fuzz_deep cohort {0} finished, fail={1}" -f $CohortName, $fail)
exit $fail
