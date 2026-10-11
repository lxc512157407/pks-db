# v7 续跑驱动（PowerShell 版，2026-10-11 深夜）——Git Bash coreutils 损坏后的替代。
# chunk12 从 partial 残账 RESUME 续跑，13/14 全新跑。
$ErrorActionPreference = 'Continue'
Set-Location F:\datachain\pks-db
$BIN = 'F:\datachain\pks-iso-target\debug\deps\slt_corpus_runner-4ef57720084a4f10.exe'
$LOG = 'F:\datachain\pks-db\target\bench_v7_runner.log'
$env:SLT_RESUME = '1'
$env:SLT_CORPUS_DIR = '..\pks-corpus\external\sqlite-slt'

foreach ($c in @('12','13','14')) {
    $base = "F:\datachain\pks-db\target\slt-ledger-v6-sqlite-chunk$c"
    $ledger = Join-Path $base 'slt-ledger-latest.json'
    if ((Test-Path $ledger) -and ((Get-Item $ledger).Length -ge 5000)) {
        $stamp = Get-Date -Format 'MMM dd HH:mm:ss yyyy'
        Add-Content $LOG "$stamp | skip chunk$c (PS驱动: 真账本已存在)"
        continue
    }
    $files = Get-Content "F:\datachain\pks-db\scripts\v5-chunks\v5_chunk$c.txt" -Raw
    $stamp = Get-Date -Format 'MMM dd HH:mm:ss yyyy'
    Add-Content $LOG "$stamp | >>> chunk$c (PS驱动)"
    $env:SLT_FILES = $files.Trim()
    $env:SLT_LEDGER_DIR = $base
    & $BIN slt_corpus_sweep -- --test-threads=1 --nocapture 2>&1 | Out-Null
    $rc = $LASTEXITCODE
    $sz = 0
    if (Test-Path $ledger) { $sz = (Get-Item $ledger).Length }
    $stamp = Get-Date -Format 'MMM dd HH:mm:ss yyyy'
    Add-Content $LOG "$stamp | <<< chunk$c exit=$rc ledger=${sz}B"
    if ($sz -lt 5000) {
        Add-Content $LOG "$stamp | !! chunk$c 空跑/异常, 中止"
        exit 1
    }
}
Add-Content $LOG "===== v7 PS-续跑 ALL DONE $(Get-Date) ====="
Write-Host 'ALL DONE'
