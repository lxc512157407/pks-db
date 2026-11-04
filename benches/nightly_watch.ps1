# pks-db watch script. Loop until 18:00.
# tests + fuzz(25) + failpoints + proptests + light benches + tpch + heavy benches(mem gate) + llm poc
#
# plan42 P0 (2026-09-04): 任务清单外置 benches/tasks.json，本脚本表驱动。
# 调度骨架（deadline/Wait-ForSlot/Run-Guarded）、门语义（进程防撞/剩余时间/内存门）、
# 全部 FIX 历史语义不变。增删任务只改 tasks.json，不改本脚本。
# ⚠️ 行为保真：fuzz 组入口设置的 CARGO_PROFILE_RELEASE_LTO/STRIP 是进程级环境变量，
# 设置后持续整个循环（后续 tpch/heavy/llm bench 构建同样在 LTO=false 下进行）——
# 这正是既有 perf 基线的采集口径，Setup 只设不重置，维持原状。

$ErrorActionPreference='SilentlyContinue'
# FIX 2026-09-17: 任务级日志——Run-Guarded 把每任务 stdout/stderr 落盘到 reports/task_logs/。
# Start-Transcript 捕不到原生程序输出，秒退任务的真实报错全部流失（2026-09-17 夜 bench_dsqp
# 编译错只能靠手工复现拿到）。transcript 保留门控/退出码骨架，细节看任务日志。
$taskLogDir = Join-Path $PSScriptRoot 'reports\task_logs'
New-Item -ItemType Directory -Force -Path $taskLogDir | Out-Null
Start-Transcript -Path "$PSScriptRoot\reports\watch_session.log" -Append | Out-Null

# FIX 2026-08-28: 值守必须从仓库根目录跑，否则 cargo 找不到 Cargo.toml（昨日全批次假成功的根因）
Set-Location (Join-Path $PSScriptRoot '..')
Write-Host "workdir: $(Get-Location)"

# 夜间值守：若当前已过 19:00，deadline 顺延到次日 10:00（用户 2026-08-29 拍板：跑满到 10 点）
# FIX 2026-09-06: 凌晨(00:00~09:59)启动=通宵场延续，deadline=当天 10:00（同拍板口径；此前该窗口启动会误判成当晚 19:00，白天继续跑扰同事）
# FIX 2026-09-17: 环境变量 NIGHTLY_DEADLINE（格式 yyyy-MM-ddTHH:mm）显式覆盖自动推导，
# 用于加时场/提前收场（如通宵跑到 12:00）。格式非法时 FATAL 退出，不静默回落自动推导。
if ($env:NIGHTLY_DEADLINE) {
    $parsed = [datetime]::MinValue
    if (-not [datetime]::TryParseExact($env:NIGHTLY_DEADLINE, 'yyyy-MM-ddTHH:mm', $null, [System.Globalization.DateTimeStyles]::None, [ref]$parsed)) {
        Write-Host "FATAL: NIGHTLY_DEADLINE='$env:NIGHTLY_DEADLINE' 格式应为 yyyy-MM-ddTHH:mm"
        Stop-Transcript | Out-Null
        exit 1
    }
    $deadline = $parsed
    Write-Host "deadline: $($deadline.ToString('yyyy-MM-dd HH:mm')) (NIGHTLY_DEADLINE override)"
} else {
    $dl = Get-Date "19:00"
    if ((Get-Date) -ge $dl) { $dl = (Get-Date "10:00").AddDays(1) }
    elseif ((Get-Date).TimeOfDay -lt (Get-Date "10:00").TimeOfDay) { $dl = Get-Date "10:00" }
    $deadline = $dl
    Write-Host "deadline: $($deadline.ToString('yyyy-MM-dd HH:mm')) (auto)"
}

# ── 2026-10-22 心跳 + 哨兵：四晚 watcher 静默消失（10-17/18/21/22，mutations 长任务时段
# 高发，无 124 无脚本结束 banner、state 零推进），当夜覆盖全丢、次日 19:05 才被发现。
# ① 心跳：Run-Guarded 每个任务前后摸一次 reports/nightly_heartbeat.txt 的 mtime，
#   哨兵按"心跳超 90min"判死（兼容旧版：文件缺失=视同超时，仅凭进程存活判定）。
# ② 哨兵：benches/nightly_sentinel.ps1 后台常驻，双确认（间隔 60s 复测）"心跳超时 +
#   无 nightly_watch 进程"后当夜补拉一次接替实例（终生一次，防繁殖；白天不补，
#   19:05 定时任务兜底）。补拉记录落 reports/sentinel.log，次晨复盘可查。
function Update-Heartbeat {
    $null = New-Item -ItemType File -Path (Join-Path $PSScriptRoot 'reports\nightly_heartbeat.txt') -Force -ErrorAction SilentlyContinue
}
Update-Heartbeat
Start-Process -FilePath 'powershell.exe' -ArgumentList @('-NoProfile','-ExecutionPolicy','Bypass','-File',(Join-Path $PSScriptRoot 'nightly_sentinel.ps1')) -WindowStyle Hidden -ErrorAction SilentlyContinue
Write-Host "sentinel: started (heartbeat=reports/nightly_heartbeat.txt)"

function Wait-ForSlot {
    param($label)
    # FIX 2026-08-30 白等 10h 教训：soak_tests 类 24h 长跑只占 2.4GB，旧逻辑
    # "见 cargo 就等"让循环从 19:49 排到 05:33 一批没跑。
    # 终版（用户拍板）：只看内存，不数进程个数——内存才是真约束；
    # 同 target 目录的 cargo 自带文件锁排队，多一个也只是等锁不压机器。
    # 门：空闲 ≥12GB（轻批次 2-4GB + 3GB 余量 + 缓存波动带）即走。
    # 外部 cargo 数量仅记录用于排查，不拦截。排除自家 fuzz 残留进程。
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
    # TimeoutMin 缺省 180：tasks.json 117/165 任务无 timeout_min，旧默认 0=无限等——
    # 2026-10-14 23:40 fuzz_sm9_key 编译风暴后管线卡死 6.5h（后经机器重启中断），
    # 任务级超时护栏（2026-10-09 落地）对无声明任务不生效，违背"卡死只损失一个任务"
    # 设计意图。180min 覆盖历史最长任务（pks-vector 90min）两倍余量；重任务显式声明更大值。
    param($Label, $Command, $TimeoutMin = 180)
    # P3: 返回值语义——'SKIPPED'=门/时限未跑；整数=命令退出码。夜巡循环据此做失败落表，
    # SKIPPED 不上报（防陈旧产物冒名当日 run）。
    if ((Get-Date) -ge $deadline) { return 'SKIPPED' }
    Write-Host "=== $Label start: $(Get-Date -Format HH:mm:ss)"
    Update-Heartbeat
    Wait-ForSlot $Label
    if ((Get-Date) -ge $deadline) { return 'SKIPPED' }
    $freeGb = (Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory / 1MB
    $rounded = [math]::Round($freeGb, 1)
    Write-Host "[$Label] free mem: $rounded GB"
    Update-Heartbeat
    if ($freeGb -lt 8) {
        Write-Host "[$Label] mem below 8GB, skip"
        return 'SKIPPED'
    }
    # FIX 2026-09-28（机器利用率优化）：本机 OS 识别到 8 逻辑核 / 47GB 内存，旧值 4 仅用一半编译并行。
    # 提至 8 = 满核编译（每个 rustc ~1-2GB，8 并行峰值 ~16GB，远低于 47GB；Wait-ForSlot 12GB 空闲门仍生效做节流）。
    # 编译阶段提速近一倍，间接让每晚能跑更多测试面。
    $env:CARGO_BUILD_JOBS = 8
    # FIX 2026-09-17: 任务 stdout/stderr 落盘 reports/task_logs/（transcript 捕不到原生输出，
    # 秒退任务的真实报错全流失——2026-09-17 夜 bench_dsqp 编译错只能手工复现拿到）。
    # ① 局部 EAP=Continue：全局 SilentlyContinue 会把原生 stderr ErrorRecord 整个吞掉，
    #    2>&1/2> 都拿不到；函数内赋值动态作用域自动还原（已验证），Continue 不 throw 不影响流程。
    # ② stderr 独立 2> 落盘：PS5.1 下 2>&1 进管道会丢 stderr（已验证 O/P 变体），
    #    err 文件首行带 NativeCommandError 包装噪声属已知，内容可 grep。
    # ③ 管道末端 cmdlet 不动 $LASTEXITCODE（已验证 exit N 语义不变，P3）。
    # ④ Out-File -Width 400 保 criterion 长行不被控制台宽度截断。
    $taskLog = Join-Path $taskLogDir ("{0}_{1}.log" -f $Label, (Get-Date -Format 'yyyyMMdd_HHmmss'))
    # ⚠️ 铁律（2026-09-25 实锤）：任务命令字符串里禁用裸 exit——Invoke-Expression 语境下 exit
    # 终止的是整个夜巡脚本（09-19~09-25 七夜连死于 mutation 组 `exit $ec`，state 冻结在 98 任务，
    # fuzz 尾部/proptest 新增/benches/tpch/slt_corpus 全组断供）。退出码回传一律 $global:LASTEXITCODE。
    $ErrorActionPreference='Continue'
    if ($TimeoutMin -gt 0) {
        # FIX 2026-10-09 任务级超时护栏：卡死只损失一个任务不再拖死整夜（10-09 凌晨门禁 executor
        # 挂 1h42m 零输出需人工杀的同型风险）。实现=子 powershell 包一层 + 本进程定时器到点杀其进程树
        # （taskkill /T 连 cargo/rustc 孙进程全清），exit 124 对齐 GNU timeout 语义。
        # Start-Job 不用：job 内 Invoke-Expression 输出重定向语义与主进程不一致，且 job 清理脆弱。
        # FIX 2026-10-10 退出码捕获改用 .NET Process API：PS5.1 Start-Process -PassThru 的 ExitCode
        # 实测恒 null（WaitForExit/Handle/-Wait 三路探针全空），昨夜 mutants 组 5 任务退出码假绿
        # （exit code: 空 → 按 0 上报 testhub）。System.Diagnostics.Process 直连 ExitCode 精确
        # （探针：exit 42 → 读回 42）。
        $inner = "Set-Location 'F:\datachain\pks-db'; " + $Command
        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        # FIX 2026-10-10 退出码捕获：.NET Process + cmd /c 原生重定向（cmd 直接写文件，无 PS5.1 管道/
        # 事件闭包坑——事件处理器闭包方案探针实测挂死；Start-Process -PassThru ExitCode 恒 null）。
        # 引号方案（探针 7 实证）：powershell -Command "<inner>"，inner 中双引号 Replace('"','\"')
        # 转义；tasks.json command 字段已核无 % 无裸双引号，cmd 语境安全。cmd /c 透传内层退出码
        # （探针：exit 3 → 读回 3；含管道/分号/单引号命令全对）。
        $innerEscaped = $inner.Replace('"', '\"')
        $psi = New-Object System.Diagnostics.ProcessStartInfo
        $psi.FileName = 'cmd.exe'
        $psi.Arguments = '/c powershell -NoProfile -ExecutionPolicy Bypass -Command "' + $innerEscaped + '" 1>"' + $taskLog + '" 2>"' + $taskLog + '.err"'
        $psi.WorkingDirectory = 'F:\datachain\pks-db'
        $psi.UseShellExecute = $false
        $child = [System.Diagnostics.Process]::Start($psi)
        # FIX 2026-11-04（BATCH-148 防守层）：运行中内存看门狗。
        # 根因：slt_corpus_runner 的 hardkill 池按超时语句数无上限补 spawn worker
        # （每个 2MB 栈 + thread_local tokio runtime），毒语料下线程/内存线性爬升
        # → 0xC00000FD 栈溢出或整机 commit 耗尽 0x1A 蓝屏（11-04 02:54/04:39
        # 两崩实录，崩点全在 duckdb_sweep 家族）。起跑门（free<8GB skip）是一次
        # 性检查拦不住运行中爬升——起跑时 36.9GB 照样 3 分钟压死。
        # 本看门狗：等待循环内每轮（15s）查整机 free，跌破 6GB 先 taskkill 本任务
        # 进程树保整机（任务红一晚 + exit 125 记账，好过机器崩一夜夜巡断）。
        # 阈值口径：8 核 rustc 并行编译峰 ~16GB + OS 常驻 ~9GB，6GB 线以下意味着
        # 任务本体（非编译）在吃满剩余——正是泄漏形态。exit 125 对齐 GNU timeout
        # 的 124 系（124=时长超时，125=内存护栏，语义可区分）。
        $memGuardTripped = $false
        while (-not $child.HasExited) {
            if ($sw.Elapsed.TotalMinutes -ge $TimeoutMin) {
                taskkill /F /T /PID $child.Id 2>$null | Out-Null
                Start-Sleep -Seconds 3
                if (-not $child.HasExited) { Stop-Process -Id $child.Id -Force -ErrorAction SilentlyContinue }
                try { $child.WaitForExit() } catch {}
                $ErrorActionPreference='SilentlyContinue'
                Write-Host "[$Label] TIMEOUT after $TimeoutMin min (exit 124) (log: $taskLog)"
                Write-Host "=== $Label done: $(Get-Date -Format HH:mm:ss)"
                Start-Sleep -Seconds 60
                $global:LASTEXITCODE = 124
                return 124
            }
            # 内存看门狗（每轮 15s 采样一次，双确认防瞬时谷误杀）
            $freeNow = (Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory / 1MB
            if ($freeNow -lt 6) {
                Start-Sleep -Seconds 20
                $freeConfirm = (Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory / 1MB
                if ($freeConfirm -lt 6) {
                    $memGuardTripped = $true
                    taskkill /F /T /PID $child.Id 2>$null | Out-Null
                    Start-Sleep -Seconds 3
                    if (-not $child.HasExited) { Stop-Process -Id $child.Id -Force -ErrorAction SilentlyContinue }
                    try { $child.WaitForExit() } catch {}
                    $ErrorActionPreference='SilentlyContinue'
                    Write-Host "[$Label] MEM-GUARD: free ${freeNow}GB->${freeConfirm}GB below 6GB, task killed to protect machine (exit 125, BATCH-148) (log: $taskLog)"
                    Write-Host "=== $Label done: $(Get-Date -Format HH:mm:ss)"
                    Start-Sleep -Seconds 60
                    $global:LASTEXITCODE = 125
                    return 125
                }
            }
            Start-Sleep -Seconds 15
        }
        try { $child.WaitForExit() } catch {}
        $ErrorActionPreference='SilentlyContinue'
        Write-Host "[$Label] exit code: $($child.ExitCode) (log: $taskLog)"
        Write-Host "=== $Label done: $(Get-Date -Format HH:mm:ss)"
        Update-Heartbeat
        Start-Sleep -Seconds 60
        if ($null -eq $child.ExitCode) { return 0 } else { return $child.ExitCode }
    }
    Invoke-Expression $Command 2> "$taskLog.err" | Out-File -FilePath $taskLog -Width 400 -Encoding utf8
    $ErrorActionPreference='SilentlyContinue'
    # FIX 2026-08-28: 记录退出码，秒退/失败不再伪装成 done
    Write-Host "[$Label] exit code: $LASTEXITCODE (log: $taskLog)"
    Write-Host "=== $Label done: $(Get-Date -Format HH:mm:ss)"
    Update-Heartbeat
    Start-Sleep -Seconds 60
    # P3: 退出码上抛（null 兜底 0——纯 PS 命令不设 $LASTEXITCODE）
    if ($null -eq $LASTEXITCODE) { return 0 } else { return $LASTEXITCODE }
}

# ── plan42 P0: 读取外置任务清单（benches/tasks.json，UTF-8） ──────────────
$tasksFile = Join-Path $PSScriptRoot 'tasks.json'
if (-not (Test-Path $tasksFile)) {
    Write-Host "FATAL: tasks.json not found: $tasksFile (plan42 P0 任务清单，不可缺)"
    Stop-Transcript | Out-Null
    exit 1
}
$manifest = Get-Content $tasksFile -Raw -Encoding UTF8 | ConvertFrom-Json

# ── plan42 P2 (2026-09-05): testhub 上报钩子（表驱动 task.report / group.report_after）──
# plan42 P3 (2026-09-05): failures 台账——任务非零退出/产物缺失/适配失败统一落表（--task-failed）。
# CLI = cargo build --features testhub --bin testhub-report；key 落盘 testhub-data/api_key.txt
# （教训：key 只注入进程环境会跨会话丢失）。上报失败不阻断夜巡（CLI 铁律 exit 0），transcript 兜底。
$runId = "$(Get-Date -Format 'yyyy-MM-ddTHH:mm')-nightly"
$gitRev = git rev-parse --short HEAD 2>$null
if (-not $gitRev) { $gitRev = 'unknown' }
$targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'D:/pks-cache/pks-db/target' }
# FIX 2026-10-09: 回退值从相对路径 'target' 改为 .cargo/config.toml 的真实主 target——
# 旧写法把 reportBin 指到仓库根 target/debug（不存在），reportBin 永远 bin not found 的帮凶之一。
$reportBin = Join-Path $targetDir 'debug/testhub-report.exe'
$testhubKeyFile = 'F:/datachain/testhub-data/api_key.txt'

# FIX 2026-09-18: 断点续跑——夜巡被杀重启（如 RestartOnFailure）后跳过本轮已完成任务，
# 不再从头白跑 module_tests 两小时。状态=已完成任务标签集合（113 标签全局唯一已验证；
# 不用线性 group/task 索引——组门跳过的组未跑任何任务，线性索引会把它误标成已完成）。
# 语义边界：状态只在进程启动时消费一次（首轮），同进程后续轮次照常全量重跑（watch 语义不变）；
# 本轮全部跑完后状态文件停在"全完成"，重启后全跳过→立即进入下一轮全量，行为等价。
$stateFile = Join-Path $PSScriptRoot 'reports\nightly_state.json'
function Load-State {
    if (Test-Path $stateFile) {
        try {
            $s = Get-Content $stateFile -Raw -Encoding UTF8 | ConvertFrom-Json
            $done = @($s.completed)
            Write-Host "[resume] state: $($done.Count) tasks completed this round (last: $($s.timestamp))"
            return $done
        } catch {
            Write-Host "[resume] state file corrupt, starting fresh"
        }
    }
    return @()
}
function Save-State {
    param($completed)
    @{ completed = $completed; timestamp = (Get-Date -Format 'yyyy-MM-ddTHH:mm:ss') } |
        ConvertTo-Json | Out-File -FilePath $stateFile -Encoding utf8
}
# 启动时消费一次；首轮结束后置空，后续轮次全量（watch 语义）。
# FIX 2026-09-18b: @(Load-State) 强制数组收集——PS 函数 return 数组经管道逐元素解包，
# 空数组→$null、单元素→标量，随后 += 沦为字符串拼接（实锤：state 文件出现 "pks-authpks-engine"）。
$script:resumeCompleted = @(Load-State)
function Invoke-Report {
    # P3: $code=Run-Guarded 返回值——'SKIPPED' 不上报（防陈旧产物冒名）；
    # 非零=任务失败，落表 failures 台账（kind=exec）；0=正常产物上报；
    # $null（组级 report_after 不传）= 正常产物上报，产物缺失也落表（kind=other）。
    param($spec, $tag, $code)
    if ($code -eq 'SKIPPED') {
        Write-Host "[$tag] report skip: task not run"
        return
    }
    if (-not (Test-Path $reportBin)) {
        Write-Host "[$tag] report skip: bin not found ($reportBin)"
        return
    }
    if (Test-Path $testhubKeyFile) {
        $env:PKS_SERVER_API_KEY = (Get-Content $testhubKeyFile -Raw).Trim()
    }
    if (($null -ne $code) -and ($code -ne 0)) {
        # FIX 2026-09-15: PS5.1 对 `--arg "value with spaces"` 有解析 bug（报"文件名太长"），
        # 改用数组 splatting 绕过。
        $reportArgs = @('--run-id', $runId, '--git-rev', $gitRev, '--task', "$($spec.kind)", '--task-failed', "exit code $code")
        & $reportBin @reportArgs
        Write-Host "[$tag] report-failed exit: $LASTEXITCODE"
        return
    }
    # FIX 2026-09-06: 无 artifact 字段的 report spec（如 kind=census 纯状态上报）被 Test-Path $null 误判 artifact missing → 绿任务刷 failures 台账噪声
    if ($spec.artifact -and -not (Test-Path $spec.artifact)) {
        # FIX 2026-09-15: PS5.1 解析 bug 修复（见 line 109-113 注释）
        $reportArgs = @('--run-id', $runId, '--git-rev', $gitRev, '--task', "$($spec.kind)", '--task-failed', "artifact missing: $($spec.artifact)", '--failure-kind', 'other')
        & $reportBin @reportArgs
        Write-Host "[$tag] report-failed(missing) exit: $LASTEXITCODE"
        return
    }
    # P3 §九：tpch 上报成功后同步回写 DSQP 基线（7d 窗口中位数；样本下限 5 = CLI 缺省）
    $cliArgs = @('--run-id', $runId, '--git-rev', $gitRev)
    if ($spec.artifact) { $cliArgs += @('--artifact', "$($spec.kind)=$($spec.artifact)") }
    if (($spec.kind -eq 'tpch') -and ($null -ne $code) -and ($code -eq 0)) { $cliArgs += '--update-baseline' }
    & $reportBin @cliArgs
    Write-Host "[$tag] report exit code: $LASTEXITCODE"
}

# 组门求值：进程防撞 → 剩余时间 → 空闲内存（顺序固定，语义见 tasks.json _gate_semantics）
function Test-GroupBlocked {
    param($group)
    $gate = $group.gate
    if ($null -eq $gate) { return $false }
    # 1. 进程防撞（通配符匹配 ProcessName）
    if ($gate.skip_if_process) {
        $running = Get-Process | Where-Object { $_.ProcessName -like $gate.skip_if_process }
        if ($running) {
            Write-Host "[$($group.name)] $($gate.process_skip_message)"
            return $true
        }
    }
    # 2. 剩余时间门（求值时实时计算，非循环入口快照）
    if ($gate.min_minutes_left) {
        $minutesLeft = ($deadline - (Get-Date)).TotalMinutes
        if ($minutesLeft -le $gate.min_minutes_left) {
            Write-Host "[$($group.name)] $($gate.time_skip_message)"
            return $true
        }
    }
    # 3. 空闲内存门（{free_gb} 占位符替换为实时值）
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

# 组前置 setup（当前仅 fuzz_env：ASan DLL 部署 + LTO/STRIP 钉子；只设不重置——见文件头行为保真注释）
function Invoke-GroupSetup {
    param($group)
    if (-not $group.setup) { return }
    switch ($group.setup) {
        'fuzz_env' {
            # FIX 2026-08-28: cargo fuzz 需在 fuzz/ 目录用 nightly 跑；-c 指定 nightly 免依赖默认工具链
            # FIX 2026-08-28b: ASan 动态库缺失会 STATUS_DLL_NOT_FOUND——每次 fuzz 批次前自动从 VS 复制
            # FIX 2026-10-09: 诚实化——旧版目的地父目录不存在时 Copy-Item 静默失败仍打印"deployed"（谎报实锤：
            # target/x86_64-pc-windows-msvc/release/ 整目录缺失，"deployed"连打数周而 dll 从未就位）。
            # 现在先建父目录、复制后回验，失败如实报错不装绿。
            $asanSrc = 'C:/Program Files/Microsoft Visual Studio/18/Insiders/VC/Tools/MSVC/14.51.36231/bin/Hostx64/x64/clang_rt.asan_dynamic-x86_64.dll'
            $asanDst = 'D:/pks-cache/pks-db/target/x86_64-pc-windows-msvc/release/clang_rt.asan_dynamic-x86_64.dll'
            $asanDstDir = Split-Path $asanDst -Parent
            if (-not (Test-Path $asanDstDir)) { New-Item -ItemType Directory -Force -Path $asanDstDir | Out-Null }
            if (-not (Test-Path $asanSrc)) {
                Write-Host "asan dll SOURCE MISSING: $asanSrc —— fuzz ASan 靶可能起不来（VS 路径漂移？）"
            } else {
                if (-not (Test-Path $asanDst)) { Copy-Item $asanSrc $asanDst -Force }
                if (Test-Path $asanDst) { Write-Host "asan dll ok: $asanDst" }
                else { Write-Host "asan dll DEPLOY FAILED（复制后回验不在）—— fuzz ASan 靶可能起不来" }
            }
            # 2026-08-29 护栏：nightly 08-27 起 sancov+MSVC 链接回归（LNK2001 段界标×4，
            # 挂靠与否无关，A/B 实证）。fuzz 批整体降级为 best-effort：失败不拖垮夜巡。
            # FIX 2026-08-31: 根因终于闭环——挂靠后根 release profile(lto=true/strip=true)
            # 渗入 fuzz 构建，fuzz/.cargo/config.toml [env] 钉子因 workspace target-dir
            # 统一化未生效；LTO 触发 nightly LLVM COMDAT 断言。修法=显式环境变量
            # 覆盖（CARGO_PROFILE_RELEASE_LTO=false），已实测 v3_scan_fuzz 15.8万 runs ✓
            $env:CARGO_PROFILE_RELEASE_LTO = "false"
            $env:CARGO_PROFILE_RELEASE_STRIP = "none"
            # FIX 2026-09-18: 补第三件 CODEGEN_UNITS=16（根 profile 为 1）——三件套完整等效
            # cargo 默认 release（=挂靠前独立包语义）。手动会话同配方实测：approx_cache_fuzz
            # 全量重编 20m52s EXIT=0 零 COMDAT/LNK 错；pgwire_frame_fuzz 冒烟 11 万 runs 零崩溃。
            # 注：真实 env 参与 cargo 自身 profile 解析（优先级高于根 [profile.release]），
            # fuzz/.cargo/config.toml [env] 表只注入子进程、对 profile 解析无效——手动复跑
            # 务必带真实 env，勿只依赖 [env] 表。
            $env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = "16"
            # FIX 2026-09-18b: ASan DLL 查找兜底——fuzz exe 实际落在 build/<hash>/out/ 深处，
            # 上方复制到 release/ 根对加载期 DLL 解析不可达（实测 STATUS_DLL_NOT_FOUND）；
            # VS Hostx64/x64 追加（非前置，防遮蔽后续任务工具解析）进 PATH 最稳。
            $env:PATH = "$env:PATH;C:/Program Files/Microsoft Visual Studio/18/Insiders/VC/Tools/MSVC/14.51.36231/bin/Hostx64/x64"
        }
        default { Write-Host "[$($group.name)] unknown setup: $($group.setup) (ignored)" }
    }
}

while ((Get-Date) -lt $deadline) {
    Write-Host ""
    Write-Host "===== loop start: $(Get-Date -Format HH:mm:ss)"

    # FIX 2026-09-18c: roundFinished 反向标志——默认 true（本轮完整跑完），
    # 任何打断（deadline 组间 break / Run-Guarded 返回 SKIPPED）置 false。
    # true=自然跑完→清空状态，同进程下一轮全量（watch 语义）；
    # false=被打断→保留状态，次日触发 Load-State 断点续跑（SKIPPED 任务未记 completed，次日重试）。
    # 组门跳过（Test-GroupBlocked）不算打断：该组无标签入 state，下一轮过门重试即可。
    $script:roundFinished = $true
    foreach ($group in $manifest.groups) {
        if ((Get-Date) -ge $deadline) { $script:roundFinished = $false; break }
        if (Test-GroupBlocked $group) { continue }
        Invoke-GroupSetup $group
        foreach ($task in $group.tasks) {
            # FIX 2026-09-18: 断点续跑——若任务标签在 resumeCompleted 集合中则跳过
            if ($script:resumeCompleted -and $script:resumeCompleted -contains $task.label) {
                Write-Host "[$($task.label)] skip (completed in previous run)"
                continue
            }
            $code = Run-Guarded $task.label $task.command $task.timeout_min
            # 任务真正执行过（非 SKIPPED）才记 completed——单任务被内存门/deadline
            # 跳过的没跑成，重启后必须重试，不能冒名已完成
            if ($code -eq 'SKIPPED') { $script:roundFinished = $false }
            if ($code -ne 'SKIPPED' -and $script:resumeCompleted -notcontains $task.label) {
                $script:resumeCompleted += $task.label
                Save-State $script:resumeCompleted
            }
            if ($task.report) { Invoke-Report $task.report $task.label $code }
        }
        if ($group.report_after) { Invoke-Report $group.report_after $group.name }
    }

    # FIX 2026-09-18c: 只有本轮自然跑完（所有组走完且未到 deadline）才清空状态让下一轮全量；
    # deadline 到点被打断的轮次保留状态——进程退出不清空，次日触发 Load-State 续跑断点。
    # 判据：foreach 正常结束未被 break（用标志位区分，break 跳出时不设标志）
    if ($script:roundFinished) {
        $script:resumeCompleted = @()
        Save-State $script:resumeCompleted
        Write-Host "[round] state cleared, next loop will run all tasks"
    } else {
        Write-Host "[round] interrupted by deadline, state kept for next-run resume"
    }
    $script:roundFinished = $false

    if ((Get-Date) -lt $deadline) {
        Write-Host "===== loop end, rest 5min: $(Get-Date -Format HH:mm:ss)"
        Start-Sleep -Seconds 300
    }
}

Write-Host "watch stopped at 18:00"
Stop-Transcript | Out-Null
