# SMOKE watch script (plan41 #9, 2026-09-04) - 夜巡短窗冒烟副本。
# 与生产 benches/nightly_watch.ps1 的 diff 仅 4 处（保真调度骨架/门语义/Setup/Run-Guarded）：
#   1. transcript -> reports\smoke_watch_session.log（冒烟日志隔离，不污染生产 transcript）
#   2. 任务清单 -> benches/smoke_tasks.json（仅本周新接线四任务，无 report 字段不上报 testhub）
#   3. deadline -> now+90min（生产为 19:00/次日 10:00；90min 窗口保证 tpch 组剩余时间门
#      min_minutes_left=45 在 fuzz 两靶（各 300s+构建）跑完后仍有余量不误跳）
#   4. 循环 -> 单趟（跑完退出，防 fuzz/tpch 重复第二遍）
# 验证目标：fuzz_pax_opseq / fuzz_bitcask_opseq / tpch_sf05（反引号 FIX 后命令形态）/
#   tpch_perf_gate（V5 GBK 修复后首次真实链路 + #9 攒数起点 v1→v2 播种/拒写双路径）。

$ErrorActionPreference='SilentlyContinue'
Start-Transcript -Path "$PSScriptRoot\reports\smoke_watch_session.log" -Append | Out-Null

# FIX 2026-08-28: 值守必须从仓库根目录跑，否则 cargo 找不到 Cargo.toml（当日全批次假成功的根因）
Set-Location (Join-Path $PSScriptRoot '..')
Write-Host "workdir: $(Get-Location)"

# SMOKE: 短窗 deadline = now + 90 分钟
$deadline = (Get-Date).AddMinutes(90)
Write-Host "SMOKE window: until $deadline"

function Wait-ForSlot {
    param($label)
    # FIX 2026-08-30 白等 10h 教训：只看内存不数进程个数（内存才是真约束）；
    # 同 target 目录的 cargo 自带文件锁排队。门：空闲 >=12GB 即走。排除自家 fuzz 残留进程。
    while ($true) {
        $cargo = Get-CimInstance Win32_Process | Where-Object {
            $_.Name -match 'cargo|rustc' -and $_.CommandLine -notmatch [regex]::Escape('pks-db\fuzz')
        }
        if (-not $cargo) { return }
        $freeGb = (Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory / 1MB
        if ($freeGb -ge 12) {
            Write-Host "[$label] parallel-ok: ext=$(@($cargo).Count), free $([math]::Round($freeGb,1))GB"
            return
        }
        Write-Host "[$label] waiting: ext=$(@($cargo).Count), free=$([math]::Round($freeGb,1))GB < 12GB"
        Start-Sleep -Seconds 15
        if ((Get-Date) -ge $deadline) { return }
    }
}

function Run-Guarded {
    param($Label, $Command)
    # P3: 'SKIPPED'=门/时限未跑；整数=命令退出码。
    if ((Get-Date) -ge $deadline) { return 'SKIPPED' }
    Write-Host "=== $Label start: $(Get-Date -Format HH:mm:ss)"
    Wait-ForSlot $Label
    if ((Get-Date) -ge $deadline) { return 'SKIPPED' }
    $freeGb = (Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory / 1MB
    $rounded = [math]::Round($freeGb, 1)
    Write-Host "[$Label] free mem: $rounded GB"
    if ($freeGb -lt 8) {
        Write-Host "[$Label] mem below 8GB, skip"
        return 'SKIPPED'
    }
    $env:CARGO_BUILD_JOBS = 4
    Invoke-Expression $Command
    # FIX 2026-08-28: 记录退出码，秒退/失败不再伪装成 done
    Write-Host "[$Label] exit code: $LASTEXITCODE"
    Write-Host "=== $Label done: $(Get-Date -Format HH:mm:ss)"
    Start-Sleep -Seconds 60
    if ($null -eq $LASTEXITCODE) { return 0 } else { return $LASTEXITCODE }
}

# SMOKE: 读冒烟任务清单（无 report 字段 -> 生产上报代码不触发，保留仅为最小 diff）
$tasksFile = Join-Path $PSScriptRoot 'smoke_tasks.json'
if (-not (Test-Path $tasksFile)) {
    Write-Host "FATAL: smoke_tasks.json not found: $tasksFile"
    Stop-Transcript | Out-Null
    exit 1
}
$manifest = Get-Content $tasksFile -Raw -Encoding UTF8 | ConvertFrom-Json

function Test-GroupBlocked {
    param($group)
    $gate = $group.gate
    if ($null -eq $gate) { return $false }
    if ($gate.skip_if_process) {
        $running = Get-Process | Where-Object { $_.ProcessName -like $gate.skip_if_process }
        if ($running) {
            Write-Host "[$($group.name)] $($gate.process_skip_message)"
            return $true
        }
    }
    if ($gate.min_minutes_left) {
        $minutesLeft = ($deadline - (Get-Date)).TotalMinutes
        if ($minutesLeft -le $gate.min_minutes_left) {
            Write-Host "[$($group.name)] $($gate.time_skip_message)"
            return $true
        }
    }
    if ($gate.min_free_gb) {
        $memNow = (Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory / 1MB
        if ($memNow -le $gate.min_free_gb) {
            $showMem = [math]::Round($memNow, 1)
            $msg = [string]$gate.mem_skip_message -replace '\{free_gb\}', $showMem
            Write-Host "[$($group.name)] $msg"
            return $true
        }
    }
    return $false
}

function Invoke-GroupSetup {
    param($group)
    if (-not $group.setup) { return }
    switch ($group.setup) {
        'fuzz_env' {
            # FIX 2026-08-28b: ASan 动态库缺失会 STATUS_DLL_NOT_FOUND——每次 fuzz 批次前自动从 VS 复制
            $asanSrc = 'C:/Program Files/Microsoft Visual Studio/18/Insiders/VC/Tools/MSVC/14.51.36231/bin/Hostx64/x64/clang_rt.asan_dynamic-x86_64.dll'
            $asanDst = 'D:/pks-cache/pks-db/target/x86_64-pc-windows-msvc/release/clang_rt.asan_dynamic-x86_64.dll'
            if ((Test-Path $asanSrc) -and -not (Test-Path $asanDst)) {
                Copy-Item $asanSrc $asanDst -Force
                Write-Host "asan dll deployed"
            }
            # FIX 2026-08-31: LTO 触发 nightly LLVM COMDAT 断言，显式环境变量覆盖
            $env:CARGO_PROFILE_RELEASE_LTO = "false"
            $env:CARGO_PROFILE_RELEASE_STRIP = "none"
        }
        default { Write-Host "[$($group.name)] unknown setup: $($group.setup) (ignored)" }
    }
}

# SMOKE: 单趟循环（原 while 生产循环跑完一趟 rest 5min 后再跑；冒烟跑一趟即退出）
while ((Get-Date) -lt $deadline) {
    Write-Host ""
    Write-Host "===== SMOKE loop start: $(Get-Date -Format HH:mm:ss)"

    foreach ($group in $manifest.groups) {
        if ((Get-Date) -ge $deadline) { break }
        if (Test-GroupBlocked $group) { continue }
        Invoke-GroupSetup $group
        foreach ($task in $group.tasks) {
            $code = Run-Guarded $task.label $task.command
            Write-Host "[$($task.label)] result: $code"
        }
    }

    Write-Host "===== SMOKE loop end (single pass): $(Get-Date -Format HH:mm:ss)"
    break
}

Write-Host "smoke watch finished"
Stop-Transcript | Out-Null
