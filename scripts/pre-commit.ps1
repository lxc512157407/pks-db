param(
    [switch]$Full,
    [switch]$SkipCoverage,
    [ValidateSet("all", "test-ratio", "file-length", "comment-density")]
    [string]$Check = "all",
    [string]$TargetDir = "src"
)

$failed = $false

function Get-RustFiles {
    param([string]$Dir)
    if (-not (Test-Path $Dir)) { return @() }
    return @(Get-ChildItem -Path $Dir -Recurse -File -Filter "*.rs" | Where-Object { $_.Name -notlike "*.back" })
}

function Test-StructFile {
    param([string]$Path)
    $name = Split-Path $Path -Leaf
    return $name -in @("subconfigs.rs", "override_types.rs", "types.rs", "enums.rs", "protocol.rs")
}

function Invoke-FileLengthCheck {
    param([string]$Dir)
    $bad = $false
    foreach ($file in Get-RustFiles $Dir) {
        $lines = @(Get-Content -LiteralPath $file.FullName).Count
        $max = if (Test-StructFile $file.FullName) { 600 } else { 400 }
        if ($lines -gt $max) {
            Write-Host "FAIL: $($file.FullName) ($lines lines > $max limit)"
            $bad = $true
        }
    }
    if ($bad) {
        Write-Host "Rule 2 violation"
        return 1
    }
    Write-Host "OK: all file lengths compliant"
    return 0
}

function Invoke-TestRatioCheck {
    param([string]$Dir)
    $bad = $false
    foreach ($file in Get-RustFiles $Dir) {
        $lines = @(Get-Content -LiteralPath $file.FullName)
        $testStart = -1
        for ($i = 0; $i -lt $lines.Count; $i++) {
            if ($lines[$i] -match "#\[cfg\(test\)\]") {
                $testStart = $i
                break
            }
        }
        if ($testStart -lt 0) { continue }
        $nextLine = if ($testStart + 1 -lt $lines.Count) { $lines[$testStart + 1] } else { "" }
        if ($nextLine -match "mod\s+\w+\s*;") { continue }
        $testLines = $lines.Count - $testStart
        $codeLines = $testStart
        $ratio = if ($codeLines -eq 0) { 100 } else { [math]::Floor($testLines * 100 / $codeLines) }
        if ($ratio -gt 30) {
            Write-Host "FAIL: $($file.FullName) (test $testLines lines / code $codeLines lines = $ratio% > 30%)"
            $bad = $true
        }
    }
    if ($bad) {
        Write-Host "Rule 16 violation"
        return 1
    }
    Write-Host "OK: all test ratios compliant"
    return 0
}

function Invoke-CommentDensityCheck {
    param([string]$Dir)
    foreach ($file in Get-RustFiles $Dir) {
        $lines = @(Get-Content -LiteralPath $file.FullName)
        $logic = 0
        $comments = 0
        foreach ($line in $lines) {
            $trim = $line.Trim()
            if ($trim -eq "" -or $trim -eq "{" -or $trim -eq "}" -or $trim -eq ";" -or $trim -eq "();") { continue }
            if ($trim.StartsWith("//") -or $trim.StartsWith("/*") -or $trim.Contains("*/")) {
                $comments++
                continue
            }
            $logic++
        }
        if ($logic -gt 20 -and $comments -eq 0) {
            Write-Host "Warning: $($file.FullName) comment density is low"
        }
    }
    Write-Host "check complete"
    return 0
}

if ($Check -eq "file-length") { exit (Invoke-FileLengthCheck $TargetDir) }
if ($Check -eq "test-ratio") { exit (Invoke-TestRatioCheck $TargetDir) }
if ($Check -eq "comment-density") { exit (Invoke-CommentDensityCheck $TargetDir) }

Write-Host "=== Step 1: test ratio ==="
$code = Invoke-TestRatioCheck $TargetDir
if ($code -ne 0) { $failed = $true }

Write-Host "=== Step 2: file length ==="
$code = Invoke-FileLengthCheck $TargetDir
if ($code -ne 0) { $failed = $true }

Write-Host "=== Step 3: cargo fmt --check ==="
& cargo fmt --check 2>&1 | Out-Null
if ($LASTEXITCODE -ne 0) { $failed = $true }

if ($Full) {
    Write-Host "=== Step 4: cargo test --all-targets ==="
    & cargo test --all-targets --no-fail-fast
    if ($LASTEXITCODE -ne 0) { $failed = $true }

    Write-Host "=== Step 5: clippy ==="
    & cargo clippy --all-targets -- -D warnings
    if ($LASTEXITCODE -ne 0) { $failed = $true }

    if (-not $SkipCoverage) {
        Write-Host "=== Step 6: coverage skipped on Windows ==="
    }
}

if ($failed) {
    Write-Host "=== PRE-COMMIT CHECK FAILED ==="
    exit 1
}

Write-Host "=== PRE-COMMIT CHECK PASSED ==="
exit 0
