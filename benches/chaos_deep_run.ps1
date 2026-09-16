# chaos_deep_run.ps1 - weekly long-haul chaos slot (2026-09-17)
#
# chaos_nemesis_tests 默认 2 轮 x 8s 负载（~1 分钟），夜巡档 4 x 60s（~5 分钟）。
# 分布式故障 bug 的复现概率与 负载时长 x 故障面 成正比（Jepsen/TiPocket 跑
# 小时~天的道理）——本脚本提供周度小时级档：NEMESIS_ROUNDS x NEMESIS_LOAD_SECS
# 提到小时级，等价于 Jepsen 的一个完整 schedule。
#
# 建议周度档（默认）：6 轮 x 10min 负载段 ≈ 1 小时+ 对账。
#
# 用法：
#   powershell -File benches/chaos_deep_run.ps1 -Rounds 6 -LoadSecs 600   # 默认
#   powershell -File benches/chaos_deep_run.ps1 -Rounds 12 -LoadSecs 900   # 3 小时档
#   powershell -File benches/chaos_deep_run.ps1 -WhatIf                    # 只打印将要执行的命令
#
# Gates：空闲内存 >= 12GB（chaos 深跑是长时任务，不同于短时测试批次，可与其他
# cargo 并行——只要内存够就放行，不设 cargo 冲突门）。
# 日志：benches/reports/chaos_deep/logs/chaos_<timestamp>.log
#
# 语义提醒（chaos_nemesis_tests.rs 文件头）：守恒律违例非零退出是"真缺口"，
# 本脚本不吞退出码——非零 = 发现问题，去看日志，不要 || true。

param(
    [int]$Rounds = 6,
    [int]$LoadSecs = 600,
    [switch]$WhatIf
)

$ErrorActionPreference = 'SilentlyContinue'
Set-Location (Join-Path $PSScriptRoot '..')

$env:CARGO_BUILD_JOBS = 4

# WhatIf 只打印意图，不做门禁不占机器（打印后直接退出）
$totalMin = [Math]::Round(($Rounds * ($LoadSecs + 90)) / 60, 1)
if ($WhatIf) {
    Write-Host "[chaos-deep] WhatIf: cargo test --features sql-full,nemesis-faults --test chaos_nemesis_tests -- --test-threads=1 --ignored --nocapture"
    Write-Host ("[chaos-deep] WhatIf: NEMESIS_ROUNDS={0} NEMESIS_LOAD_SECS={1} (~{2} min total)" -f $Rounds, $LoadSecs, $totalMin)
    exit 0
}

# ── 内存门：free >= 12GB（重任务：编译 + nemesis 测试进程） ──────────────
$freeGb = (Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory / 1MB
if ($freeGb -lt 12) {
    Write-Host ("[chaos-deep] free {0:N1}GB < 12GB gate, abort" -f $freeGb)
    exit 1
}

$logDir = Join-Path (Get-Location).Path 'benches/reports/chaos_deep/logs'
New-Item -ItemType Directory -Force -Path $logDir | Out-Null
$stamp = Get-Date -Format 'yyyyMMdd_HHmmss'
$log = Join-Path $logDir ("chaos_{0}.log" -f $stamp)

$totalMin = [Math]::Round(($Rounds * ($LoadSecs + 90)) / 60, 1)
Write-Host ("[chaos-deep] rounds={0} load={1}s each (~{2} min total incl. drain/reconcile)" -f $Rounds, $LoadSecs, $totalMin)
Write-Host ("[chaos-deep] log -> {0}" -f $log)

# NEMESIS_* 双通道（r1/r2 实跑：$env: 方式 load_secs 传到但 rounds 恒为默认 2，
# 机制不明；cmd set 无空格连写避免尾空格——"12 " 会被 u64::from_str 拒掉回落 2）
$env:NEMESIS_ROUNDS = "$Rounds"
$env:NEMESIS_LOAD_SECS = "$LoadSecs"
$setEnv = "set NEMESIS_ROUNDS=$Rounds&&set NEMESIS_LOAD_SECS=$LoadSecs&& "

$cmd = "cargo test --features sql-full,nemesis-faults --test chaos_nemesis_tests -- --test-threads=1 --ignored --nocapture"

Write-Host ("[chaos-deep] start {0}" -f (Get-Date -Format HH:mm:ss))
$t0 = Get-Date
# cmd-level redirect（fuzz_deep_run.ps1 FIX 2026-09-13a 同款坑）：PS 管道捕不到
# 测试子进程 stderr，须 cmd 内核重定向；引号用 PS 双引号翻倍（""）——
# 反引号转义（`"）在 PS→cmd 传参时被打碎，cmd 收到空命令秒退（首次实跑踩坑）
cmd /c "$setEnv$cmd >> ""$log"" 2>&1"
$code = $LASTEXITCODE
$mins = ((Get-Date) - $t0).TotalMinutes

if (Test-Path $log) { Get-Content $log -Tail 15 | Write-Host }
else { Write-Host "[chaos-deep] WARN: log not written: $log" }

Write-Host ("[chaos-deep] done exit={0} ({1:N1} min)" -f $code, $mins)
if ($code -ne 0) {
    # 守恒律违例/重试耗尽 = 真缺口：不吞退出码，周度档发现问题是收获不是事故
    Write-Host "[chaos-deep] NON-ZERO EXIT: conservation violation or retry exhaustion - see log above"
    exit $code
}
Write-Host '[chaos-deep] all rounds clean'
