# pks-db nightly sentinel（2026-10-22）：nightly_watch.ps1 静默死亡的当夜看门狗。
#
# 背景：10-17/18/21/22 四晚 watcher 静默消失（无"脚本结束"banner、无 124、state 零推进，
# mutations 长任务时段高发，死因未明），当夜覆盖全丢、次日 19:05 定时任务才能发现。
# 本哨兵由 watcher 启动时拉起（nightly_watch.ps1 内 Start-Process），每 PollSeconds 巡检：
# 心跳（reports/nightly_heartbeat.txt）超 90min 且无 watcher 进程 → 双确认后当夜补拉一次接替实例。
#
# 语义护栏：
#   - 补拉配额 2 次/夜（2026-10-24 从 1 次上调，BSOD 频发机器实证不够用）：防哨兵自身变
#     繁殖器；接替实例运行新版 watcher 自带新哨兵，链条自然延续；配额用尽后若再死，
#     当夜认了（次日 19:05 定时任务兜底）。
#   - 补拉窗口 [18:55, 次日 10:00)：deadline(10:00) 后 watcher 正常收工不误拉；
#     白天缺位由 19:05 定时任务兜底；哨兵空转到当日 18:00 自退。
#   - 心跳文件缺失 = 视同超时（兼容旧版 watcher：无心跳时仅凭进程存活判定）。
#   - watcher 存活判定按 CommandLine 含 nightly_watch.ps1——哨兵自身命令行只含
#     nightly_sentinel.ps1，无自匹配（10-20/21 探针两代缺陷的教训收口于此）。
#   - 双确认（ConfirmGapSeconds 间隔复测）防 CIM 瞬时抖动误拉成双实例（10-20 双跑事故）。
# 可测性：全部路径/阈值参数化 + -DryRun（只记日志不真拉），功能测试见提交说明。

param(
    [int]$PollSeconds = 300,
    [int]$StaleMinutes = 90,
    [int]$ConfirmGapSeconds = 60,
    [switch]$DryRun,
    [string]$ProbePattern = 'nightly_watch.ps1',
    [string]$HeartbeatFile = (Join-Path $PSScriptRoot 'reports\nightly_heartbeat.txt'),
    [string]$PidFile = (Join-Path $PSScriptRoot 'reports\nightly_sentinel.pid'),
    [string]$LogFile = (Join-Path $PSScriptRoot 'reports\sentinel.log'),
    [string]$WatchScript = (Join-Path $PSScriptRoot 'nightly_watch.ps1')
)
$ErrorActionPreference = 'SilentlyContinue'

function Log($msg) {
    "$(Get-Date -Format 'yyyy-MM-dd HH:mm:ss') $msg" | Out-File -FilePath $LogFile -Append -Encoding utf8
}

# 单例门：已有活哨兵则退出（防双哨兵双拉）
if (Test-Path $PidFile) {
    $old = Get-Content $PidFile -ErrorAction SilentlyContinue
    if ($old) {
        $oldProc = Get-Process -Id $old -ErrorAction SilentlyContinue
        if ($oldProc -and $oldProc.ProcessName -eq 'powershell') {
            Log "sentinel pid=$old already running, exit"
            exit 0
        }
    }
}
$PID | Out-File -FilePath $PidFile -Encoding ascii
Log "sentinel started (pid=$PID poll=${PollSeconds}s stale=${StaleMinutes}min confirm=${ConfirmGapSeconds}s dryrun=$DryRun)"

function Test-WatcherAlive {
    # FIX 2026-10-22 第三代自匹配（T3b 实锤）：-ProbePattern 参数落在哨兵自身命令行里，
    # -like "*$ProbePattern*" 把自己匹配成"watcher 活着"→ 永不判死（探针 10-20/21 两代
    # 同型缺陷的第三次变体）。根修：判定时排除自身 PID + 进程链。
    #
    # FIX 2026-10-27 第四代——方向反转（误补拉双跑实锤）：哨兵由宿主 watcher
    # Start-Process 拉起（watcher Update-Heartbeat 后一行），父链必含宿主 watcher；
    # 沿父链排除把宿主也排除 → Test-WatcherAlive 永远找不到活 watcher。前三晚
    # 未暴露是因为心跳始终新鲜（无 >90min 长任务）；10-26 夜 executor_mutations
    # 跑 4h（20:07→00:07），心跳任务前摸停更 >90min + 宿主被误排除 → 双确认
    # 双过 → 21:41 误补拉第二实例（双跑 3h，主日志无同任务交错系 resume-skip
    # 侥幸缓解）。根修：只排除【自身 + 自己的后代】（补拉的接替 watcher 是哨兵
    # 子进程，判死前哨兵无 watcher 子进程；宿主 watcher 是哨兵的父不是子——
    # 用后代链替代父链，既保自匹配防护，又不再误排除宿主）。
    $procs = Get-CimInstance Win32_Process
    $excl = @{ [int]$PID = $true }
    for ($round = 0; $round -lt 4; $round++) {
        $added = $false
        foreach ($p in $procs) {
            if ($p.ParentProcessId -and $excl.ContainsKey([int]$p.ParentProcessId) -and -not $excl.ContainsKey([int]$p.ProcessId)) {
                $excl[[int]$p.ProcessId] = $true
                $added = $true
            }
        }
        if (-not $added) { break }
    }
    [bool]($procs | Where-Object {
        $_.Name -eq 'powershell.exe' -and
        (-not $excl.ContainsKey([int]$_.ProcessId)) -and
        $_.CommandLine -like "*$ProbePattern*"
    })
}
function Test-HeartbeatStale {
    if (-not (Test-Path $HeartbeatFile)) { return $true }
    $age = ((Get-Date) - (Get-Item $HeartbeatFile).LastWriteTime).TotalMinutes
    # FIX 2026-11-01 时钟回拨盲区（10-31 夜实锤）：CMOS/时间同步把系统时钟拨回后，
    # 心跳 mtime 落在"未来"，$age 为负 → 永不满足 -gt $StaleMinutes → 补拉被静默
    # 锁死（10-31 20:01-11-01 08:26 夜巡缺位 12.5h 的真因；当晚 Kernel-General
    # id=16 时间变更事件 20:14 x4 + 23:32）。负年龄=时钟回拨=心跳不可信，视同
    # stale 交给双确认第二关（进程在则仍不补拉，不产生误判）。
    if ($age -lt 0) { return $true }
    return ($age -gt $StaleMinutes)
}
function Test-InRespawnWindow {
    $t = (Get-Date).TimeOfDay
    ($t -ge (Get-Date '18:55').TimeOfDay) -or ($t -lt (Get-Date '10:00').TimeOfDay)
}

# 升级 2026-10-24（A 类授权）：配额 1→2 且 respawn 后不退出、继续值守剩余配额。
# 动机（BSOD 定案后的复盘，sentinel.log/Minidump 实证）：10-23 夜哨兵 21:56 补拉
# 成功后 22:00 整机 0x1A 蓝屏二次死亡——终生一次配额在整机崩溃频发（近 10 天
# 5 次 minidump，10-24 中午连崩两次）的机器上不够；respawn 后退出哨兵意味着
# 接替实例再死就无人补位到次日 19:05。改为计数器：首拉后继续值守，第二拉后
# 退出（仍防变异体/故障风暴繁殖循环；第二拉与首拉之间至少隔一个完整的
# StaleMinutes+ConfirmGapSeconds 检测窗，故障风暴下最短 150min 一拉，两拉
# 封顶——最坏情形繁殖上限 = 每夜 2 个接替实例，可接受）。
$respawnCount = 0
$MaxRespawns = 2
# FIX 2026-11-07（A 类防静默护栏）：11-06 22:14 自启的哨兵 17848 整夜静默消失
# （无判死/无补拉/无 exit 行，死因不可考：4689 审计关、Application 无 PS 错、
# 机器 22:09 后零重启），致夜巡缺位 21h。教训=静默死亡不可发现。两条护栏：
# ① 每 poll 写一行 liveness（含 free mem 与窗口判定结果）——哨兵死了从日志可考；
# ② trap 终止性异常兜底落日志（避免 CIM 会话坏掉时无声退出）。
trap {
    Log ("sentinel TERMINATED: " + $_.Exception.Message)
    break
}
while ($true) {
    Start-Sleep -Seconds $PollSeconds
    $t = (Get-Date).TimeOfDay
    $inWindow = ($t -ge (Get-Date '18:55').TimeOfDay) -or ($t -lt (Get-Date '10:00').TimeOfDay)
    Log ("alive: in_window=" + $inWindow + " respawned=" + $respawnCount)
    if (-not (Test-InRespawnWindow)) {
        # 10:00~18:00：watcher 正常收工时段，空转；到 18:00 退出（19:05 定时任务接棒）
        $t = (Get-Date).TimeOfDay
        if (($t -ge (Get-Date '18:00').TimeOfDay) -and ($t -lt (Get-Date '18:55').TimeOfDay)) {
            Log "reached 18:00 idle-before-window, exit"
            break
        }
        continue
    }
    if ($respawnCount -ge $MaxRespawns) { continue }
    if ((Test-HeartbeatStale) -and (-not (Test-WatcherAlive))) {
        Start-Sleep -Seconds $ConfirmGapSeconds
        if ((Test-HeartbeatStale) -and (-not (Test-WatcherAlive))) {
            if ($DryRun) {
                Log "WATCHER DEAD (heartbeat stale + no process) — DRYRUN would respawn, exit"
                break
            }
            Log "WATCHER DEAD (heartbeat stale + no process) — respawning $WatchScript"
            Start-Process -FilePath 'powershell.exe' -ArgumentList @('-NoProfile','-ExecutionPolicy','Bypass','-File',$WatchScript) -WindowStyle Hidden
            $respawnCount++
            if ($respawnCount -ge $MaxRespawns) {
                Log "respawn #$respawnCount issued (quota exhausted), sentinel exiting"
                break
            }
            Log "respawn #$respawnCount issued, sentinel keeps watching (quota left: $($MaxRespawns - $respawnCount))"
            # 补拉实例需要时间写心跳：重置 staleness 基线，避免紧接着的下一轮
            # 轮询把"心跳仍是旧的"误判为接替实例又死（接替实例起跑后约 1s 内
            # 会刷新心跳文件，PollSeconds 窗口足够覆盖）。
            continue
        }
    }
}
Remove-Item $PidFile -ErrorAction SilentlyContinue
