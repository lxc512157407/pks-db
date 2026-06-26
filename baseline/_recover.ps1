# Plan 0 Phase 2 - S0.6 Original File Recovery Script
# Recover all deleted(D)/renamed(R) .rs source files from git history
# Output: baseline/original/<path> + baseline/_recovery_data.csv

$ErrorActionPreference = 'Continue'
$root = 'f:\datachain\pks-db'
Set-Location $root

$origDir = Join-Path $root 'baseline\original'
$logFile = Join-Path $root 'baseline\_recovery_data.csv'

# CSV header: kind,commit,oldPath,newPath,status,lineCount
$header = 'kind,commit,oldPath,newPath,status,lineCount'
[System.IO.File]::WriteAllText($logFile, $header + "`n", (New-Object System.Text.UTF8Encoding $false))

function Write-Log($kind, $commit, $oldP, $newP, $status, $lines) {
    $row = "$kind,$commit,$oldP,$newP,$status,$lines"
    [System.IO.File]::AppendAllText($logFile, $row + "`n", (New-Object System.Text.UTF8Encoding $false))
}

# --- Collect deletion records (D) ---
$raw = git log --diff-filter=D --name-status --pretty=format:'@@@%H' 2>&1
$curCommit = ''
$deletedRecords = @()
foreach ($line in $raw) {
    $line = "$line".Trim()
    if ($line -eq '') { continue }
    if ($line.StartsWith('@@@')) {
        $curCommit = $line.Substring(3)
        continue
    }
    if ($line -match '^D\s+(.+)$') {
        $path = $Matches[1].Trim()
        if ($path -match '\.rs$') {
            $deletedRecords += [pscustomobject]@{ Commit = $curCommit; Path = $path }
        }
    }
}

# --- Collect rename records (R) ---
$rawR = git log --diff-filter=R --name-status -M --pretty=format:'@@@%H' 2>&1
$curCommit = ''
$renamedRecords = @()
foreach ($line in $rawR) {
    $line = "$line".Trim()
    if ($line -eq '') { continue }
    if ($line.StartsWith('@@@')) {
        $curCommit = $line.Substring(3)
        continue
    }
    if ($line -match '^R\S*\s+(.+?)\s+(.+)$') {
        $oldP = $Matches[1].Trim()
        $newP = $Matches[2].Trim()
        if ($oldP -match '\.rs$') {
            $renamedRecords += [pscustomobject]@{ Commit = $curCommit; OldPath = $oldP; NewPath = $newP }
        }
    }
}

Write-Output "Parsed: D=$($deletedRecords.Count) R=$($renamedRecords.Count)"

# --- Recover deleted files ---
$seenDel = @{}
$recoveredDel = 0
$failedDel = 0
$emptyDel = 0

foreach ($rec in $deletedRecords) {
    $path = $rec.Path
    if ($seenDel.ContainsKey($path)) { continue }
    $seenDel[$path] = $true
    $commit = $rec.Commit
    try {
        $content = git show "$commit~1`:$path" 2>$null
        if ($null -eq $content) {
            Write-Log 'D' $commit $path '' 'FAILED_EMPTY' 0
            $failedDel++
            continue
        }
        $text = ($content -join "`n")
        $lineCount = @($content).Count
        if ($lineCount -le 1 -and $text.Trim() -eq '') {
            Write-Log 'D' $commit $path '' 'EMPTY_SKIPPED' 0
            $emptyDel++
            continue
        }
        $dest = Join-Path $origDir $path
        $destDir = Split-Path $dest -Parent
        if (-not (Test-Path $destDir)) { New-Item -ItemType Directory -Force -Path $destDir | Out-Null }
        [System.IO.File]::WriteAllText($dest, $text, (New-Object System.Text.UTF8Encoding $false))
        Write-Log 'D' $commit $path '' 'OK' $lineCount
        $recoveredDel++
    } catch {
        Write-Log 'D' $commit $path '' 'ERROR' -1
        $failedDel++
    }
}

# --- Recover renamed files (content before rename) ---
$seenRen = @{}
$recoveredRen = 0
$failedRen = 0
$emptyRen = 0

foreach ($rec in $renamedRecords) {
    $oldPath = $rec.OldPath
    if ($seenRen.ContainsKey($oldPath)) { continue }
    $seenRen[$oldPath] = $true
    $commit = $rec.Commit
    $newPath = $rec.NewPath
    try {
        $content = git show "$commit~1`:$oldPath" 2>$null
        if ($null -eq $content) {
            Write-Log 'R' $commit $oldPath $newPath 'FAILED_EMPTY' 0
            $failedRen++
            continue
        }
        $text = ($content -join "`n")
        $lineCount = @($content).Count
        if ($lineCount -le 1 -and $text.Trim() -eq '') {
            Write-Log 'R' $commit $oldPath $newPath 'EMPTY_SKIPPED' 0
            $emptyRen++
            continue
        }
        $dest = Join-Path $origDir $oldPath
        $destDir = Split-Path $dest -Parent
        if (-not (Test-Path $destDir)) { New-Item -ItemType Directory -Force -Path $destDir | Out-Null }
        [System.IO.File]::WriteAllText($dest, $text, (New-Object System.Text.UTF8Encoding $false))
        Write-Log 'R' $commit $oldPath $newPath 'OK' $lineCount
        $recoveredRen++
    } catch {
        Write-Log 'R' $commit $oldPath $newPath 'ERROR' -1
        $failedRen++
    }
}

Write-Output "===== RECOVERY COMPLETE ====="
Write-Output "Deleted files: OK=$recoveredDel FAILED=$failedDel EMPTY=$emptyDel"
Write-Output "Renamed files: OK=$recoveredRen FAILED=$failedRen EMPTY=$emptyRen"
Write-Output "Log file: $logFile"
