# pks-db nightly sentinel（2026-10-22）：nightly_watch.ps1 静默死亡的当夜看门狗。
#
# 背景：10-17/18/21/22 四晚 watcher 静默消失（无"脚本结束"banner、无 124、state 零推进，
# mutations 长任务时段高发，死因未明），当夜覆盖全丢、次日 19:05 定时任务才能发现。
# 本哨兵由 watcher 启动时拉起（nightly_watch.ps1 内 Start-Process），每 PollSeconds 巡检：
# 心跳（reports/nightly_heartbeat.txt）超 90min 且无 watcher 进程 → 双确认后当夜补拉一次接替实例。
#
# 语义护栏：
#   - 终生只补拉一次（respawned 标志）：防哨兵自身变繁殖器；接替实例运行新版 watcher 自带
#     新哨兵，链条自然延续；若接替实例再死，当夜就认了（次日 19:05 定时任务兜底）。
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
    # 同型缺陷的第三次变体）。根修：判定时排除自身 PID + 父进程链（Start-Process 链上
    # 父 powershell 的命令行同样含该参数）。默认参数下哨兵命令行只含 nightly_sentinel.ps1
    # 不含 nightly_watch.ps1，恰好安全——但靠巧合不是设计，按 PID 树排除才是根修。
    $selfTree = @{ [int]$PID = $true }
    $p = Get-CimInstance Win32_Process -Filter "ProcessId=$PID" -ErrorAction SilentlyContinue
    while ($p -and $p.ParentProcessId -and (-not $selfTree.ContainsKey([int]$p.ParentProcessId)) -and $selfTree.Count -lt 8) {
        $selfTree[[int]$p.ParentProcessId] = $true
        $p = Get-CimInstance Win32_Process -Filter "ProcessId=$($p.ParentProcessId)" -ErrorAction SilentlyContinue
    }
    [bool](Get-CimInstance Win32_Process | Where-Object {
        $_.Name -eq 'powershell.exe' -and
        (-not $selfTree.ContainsKey([int]$_.ProcessId)) -and
        $_.CommandLine -like "*$ProbePattern*"
    })
}
function Test-HeartbeatStale {
    if (-not (Test-Path $HeartbeatFile)) { return $true }
    $age = ((Get-Date) - (Get-Item $HeartbeatFile).LastWriteTime).TotalMinutes
    return ($age -gt $StaleMinutes)
}
function Test-InRespawnWindow {
    $t = (Get-Date).TimeOfDay
    ($t -ge (Get-Date '18:55').TimeOfDay) -or ($t -lt (Get-Date '10:00').TimeOfDay)
}

$respawned = $false
while ($true) {
    Start-Sleep -Seconds $PollSeconds
    if (-not (Test-InRespawnWindow)) {
        # 10:00~18:00：watcher 正常收工时段，空转；到 18:00 退出（19:05 定时任务接棒）
        $t = (Get-Date).TimeOfDay
        if (($t -ge (Get-Date '18:00').TimeOfDay) -and ($t -lt (Get-Date '18:55').TimeOfDay)) {
            Log "reached 18:00 idle-before-window, exit"
            break
        }
        continue
    }
    if ($respawned) { continue }
    if ((Test-HeartbeatStale) -and (-not (Test-WatcherAlive))) {
        Start-Sleep -Seconds $ConfirmGapSeconds
        if ((Test-HeartbeatStale) -and (-not (Test-WatcherAlive))) {
            if ($DryRun) {
                Log "WATCHER DEAD (heartbeat stale + no process) — DRYRUN would respawn, exit"
                break
            }
            Log "WATCHER DEAD (heartbeat stale + no process) — respawning $WatchScript"
            Start-Process -FilePath 'powershell.exe' -ArgumentList @('-NoProfile','-ExecutionPolicy','Bypass','-File',$WatchScript) -WindowStyle Hidden
            $respawned = $true
            Log "respawn issued, sentinel exiting"
            break
        }
    }
}
Remove-Item $PidFile -ErrorAction SilentlyContinue
