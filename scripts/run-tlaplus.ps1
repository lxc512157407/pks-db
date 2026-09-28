# 一键运行 PKS-DB 的 TLA+ 形式化验证（TLC model checker）。
#
# 机器无 Java 时自动下载 Azul Zulu JDK 17（cdn.azul.com，CN 网络可用）；
# tla2tools.jar 自动从 ghproxy.net（优先）/ GitHub release 下载。
# 已装 Java 则直接复用，无需下载。
#
# 用法（PowerShell）：
#   pwsh scripts/run-tlaplus.ps1                 # 跑全部规范
#   pwsh scripts/run-tlaplus.ps1 RaftSafety      # 只跑单个
#   pwsh scripts/run-tlaplus.ps1 RaftMultiSlot
$ErrorActionPreference = 'Stop'

$ROOT = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$SPEC_DIR = Join-Path $ROOT 'docs/formal-verification'
$CACHE = Join-Path $ROOT '.tlaplus'
$BIN = Join-Path $CACHE 'bin'
$JAR = Join-Path $BIN 'tla2tools.jar'

# 1) 解析 / 自动下载 Java
$JAVA_BIN = $null
if (Get-Command java -ErrorAction SilentlyContinue) {
    $JAVA_BIN = 'java'
} else {
    $JDK_URL = 'https://cdn.azul.com/zulu/bin/zulu17.68.203-ca-jdk17.0.20.1-win_x64.zip'
    $JDK_DIR = 'zulu17.68.203-ca-jdk17.0.20.1-win_x64'
    $JDK_PATH = Join-Path $CACHE 'jdk'
    $JAVA_EXE = Join-Path $JDK_PATH (Join-Path $JDK_DIR 'bin/java.exe')
    if (-not (Test-Path $JAVA_EXE)) {
        Write-Host ':: 未检测到 java，下载 Zulu JDK 17 ...'
        New-Item -ItemType Directory -Force -Path $JDK_PATH | Out-Null
        $JDK_FILE = Join-Path $CACHE 'jdk.zip'
        Invoke-WebRequest -Uri $JDK_URL -OutFile $JDK_FILE -UseBasicParsing
        Expand-Archive -Path $JDK_FILE -DestinationPath $JDK_PATH -Force
        Remove-Item $JDK_FILE
    }
    $JAVA_BIN = $JAVA_EXE
}

# 2) 下载 tla2tools.jar
if (-not (Test-Path $JAR)) {
    Write-Host ':: 下载 tla2tools.jar ...'
    New-Item -ItemType Directory -Force -Path $BIN | Out-Null
    try {
        Invoke-WebRequest -Uri 'https://ghproxy.net/https://github.com/tlaplus/tlaplus/releases/download/v1.8.0/tla2tools.jar' -OutFile $JAR -UseBasicParsing
    } catch {
        Invoke-WebRequest -Uri 'https://github.com/tlaplus/tlaplus/releases/download/v1.8.0/tla2tools.jar' -OutFile $JAR -UseBasicParsing
    }
}

# 3) 运行 TLC（在临时目录跑，避免污染 docs/formal-verification）
function Run-Spec([string]$Name) {
    $tla = "$Name.tla"; $cfg = "$Name.cfg"
    if (-not (Test-Path (Join-Path $SPEC_DIR $tla)) -or -not (Test-Path (Join-Path $SPEC_DIR $cfg))) {
        Write-Error "缺少规范文件: $Name"
        return 1
    }
    $work = New-Item -ItemType Directory -Force -Path (Join-Path $env:TEMP ("tla-" + [guid]::NewGuid())) | Select-Object -ExpandProperty FullName
    Copy-Item (Join-Path $SPEC_DIR $tla) $work
    Copy-Item (Join-Path $SPEC_DIR $cfg) $work
    Write-Host "===== TLC: $Name ====="
    & $JAVA_BIN -Xmx3g -XX:+UseParallelGC -jar $JAR -workers auto -fp 128 (Join-Path $work $tla)
    $rc = $LASTEXITCODE
    Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue   # 临时目录仅做卫生清理；Windows 下 TLC 刚写的 trace 文件可能暂锁，忽略删除失败
    if ($rc -ne 0) {
        Write-Error "TLC 抓到违例或异常，安全规范未通过: $Name"
        exit 1
    }
    return 0
}

# 负向测试：该规范“应当触发违例”（证明规约确实在盯这条铁律）。
# 若 TLC 返回非 0（抓到违例）则视为通过；若返回 0（没抓到）则规约已失效。
function Run-Negative-Spec([string]$Name) {
    $tla = "$Name.tla"; $cfg = "$Name.cfg"
    if (-not (Test-Path (Join-Path $SPEC_DIR $tla)) -or -not (Test-Path (Join-Path $SPEC_DIR $cfg))) {
        Write-Error "缺少规范文件: $Name"
        return 1
    }
    $work = New-Item -ItemType Directory -Force -Path (Join-Path $env:TEMP ("tla-" + [guid]::NewGuid())) | Select-Object -ExpandProperty FullName
    Copy-Item (Join-Path $SPEC_DIR $tla) $work
    Copy-Item (Join-Path $SPEC_DIR $cfg) $work
    Write-Host "===== TLC (负向, 期望违例): $Name ====="
    $out = Join-Path $work 'tlc.out'
    & $JAVA_BIN -Xmx3g -XX:+UseParallelGC -jar $JAR -workers auto -fp 128 (Join-Path $work $tla) *> $out
    $rc = $LASTEXITCODE
    # 必须真的看到 “is violated” 才算通过——否则配置写错不变量名 / 模块解析失败也会退出非 0 而被误判为“抓到违例”。
    $violated = Select-String -Path $out -SimpleMatch 'is violated' -Quiet
    Get-Content $out | Write-Host
    Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue   # 临时目录仅做卫生清理；Windows 下 TLC 刚写的 trace 文件可能暂锁，忽略删除失败
    if ($rc -ne 0 -and $violated) {
        Write-Host ":: 负向测试按预期触发违例（规约敏感性 OK）"
        return 0
    } elseif ($rc -ne 0) {
        Write-Error "负向测试退出非 0 但未见不变量违例（疑为规约/配置错误，而非预期违例）: $Name"
        return 1
    } else {
        Write-Error "负向测试未触发违例，规约可能已失效: $Name"
        return 1
    }
}

if ($args.Count -ge 1) {
    if ($args[0] -eq '--negative') {
        Run-Negative-Spec $args[1]
    } else {
        Run-Spec $args[0]
    }
} else {
    Run-Spec 'RaftSafety'
    Run-Spec 'RaftMultiSlot'
    Run-Spec 'RaftMultiSlot_live'
    Run-Spec 'LeaderLease'
    Run-Spec 'Membership'
    Run-Spec 'WALRecovery'
    Run-Spec 'WALRecovery_live'
    Run-Spec 'SITransaction'
    Run-Spec 'ElectionPreVote'
    Run-Negative-Spec 'Membership_buggy'
    Run-Negative-Spec 'WALRecovery_buggy'
    Run-Negative-Spec 'SITransaction_buggy'
    Run-Negative-Spec 'ElectionPreVote_buggy'
    Run-Negative-Spec 'ElectionPreVote_nocontact_buggy'
}
