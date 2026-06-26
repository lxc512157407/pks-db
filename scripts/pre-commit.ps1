# pre-commit.ps1 - CI check entry point (PowerShell, Windows compatible)
# Plan 7 S7.19: unified script entry for ci_scripts_tests.rs
# Usage:
#   powershell -File scripts/pre-commit.ps1 -Check file-length -TargetDir <dir>
#   powershell -File scripts/pre-commit.ps1 -Check test-ratio -TargetDir <dir>
#   powershell -File scripts/pre-commit.ps1 -Check comment-density -TargetDir <dir>

param(
    [Parameter(Mandatory=$true)]
    [ValidateSet("file-length", "test-ratio", "comment-density")]
    [string]$Check,

    [Parameter(Mandatory=$true)]
    [string]$TargetDir
)

$ErrorActionPreference = "Stop"

# ===========================================================================
# check-file-length: Iron Law 2 - core logic <= 400, pure data <= 600 lines
# ===========================================================================
function Check-FileLength {
    param([string]$Dir)
    $MAX_CORE = 400
    $MAX_STRUCT = 600
    $FAILED = $false

    $rsFiles = Get-ChildItem -Path $Dir -Filter "*.rs" -Recurse -ErrorAction SilentlyContinue
    if (-not $rsFiles) {
        Write-Host "OK: all files within length limits (empty directory)"
        return 0
    }

    foreach ($f in $rsFiles) {
        $lines = (Get-Content $f.FullName -ErrorAction SilentlyContinue).Count
        # Pure struct file detection: filename matches config/subconfig/override/types/enums/mod/protocol
        $isStruct = $f.Name -match '(subconfigs|override_types|types|enums|mod|protocol)\.rs$'
        $max = if ($isStruct) { $MAX_STRUCT } else { $MAX_CORE }
        if ($lines -gt $max) {
            Write-Host "FAIL: $($f.FullName) ($lines lines exceeds $max limit)"
            $FAILED = $true
        }
    }

    if (-not $FAILED) {
        Write-Host "OK: all files within length limits"
        return 0
    } else {
        Write-Host ""
        Write-Host "Iron Law 2 violation: split oversized files"
        return 1
    }
}

# ===========================================================================
# check-test-ratio: Iron Law 16 - inline test ratio <= 30%
# ===========================================================================
function Check-TestRatio {
    param([string]$Dir)
    $MAX_RATIO = 30
    $FAILED = $false

    $rsFiles = Get-ChildItem -Path $Dir -Filter "*.rs" -Recurse -ErrorAction SilentlyContinue |
        Where-Object { -not $_.Name.EndsWith('.back') }
    if (-not $rsFiles) {
        Write-Host "OK: all files test-ratio compliant (empty directory)"
        return 0
    }

    foreach ($f in $rsFiles) {
        $content = Get-Content $f.FullName -Raw -ErrorAction SilentlyContinue
        if (-not $content) { continue }

        # Find #[cfg(test)] position
        $match = [regex]::Match($content, '#\[cfg\(test\)\]')
        if (-not $match.Success) { continue }

        $testAttrIndex = $match.Index
        $lines = $content -split "`r?`n"
        $totalLines = $lines.Count

        # Find the line number of #[cfg(test)]
        $testAttrLine = 0
        $pos = 0
        for ($i = 0; $i -lt $lines.Count; $i++) {
            $pos += $lines[$i].Length + [Environment]::NewLine.Length
            if ($pos -gt $testAttrIndex) {
                $testAttrLine = $i + 1
                break
            }
        }

        # Read next line after #[cfg(test)], check if mod xxx; (external ref) or mod xxx { (inline)
        $nextLine = ""
        if ($testAttrLine -lt $lines.Count) {
            $nextLine = $lines[$testAttrLine].Trim()
        }

        # External module ref: mod xxx; -> tests already separated, skip
        if ($nextLine -match '^mod\s+\w+;') {
            continue
        }

        # Inline block: count from #[cfg(test)] to end of file as test code
        $testLines = $totalLines - $testAttrLine + 1
        $codeLines = $testAttrLine - 1

        if ($codeLines -eq 0) {
            $ratio = 100
        } else {
            $ratio = [math]::Floor($testLines * 100 / $codeLines)
        }

        if ($ratio -gt $MAX_RATIO) {
            Write-Host "FAIL: $($f.FullName) (test $testLines lines / code $codeLines lines = ${ratio}% exceeds ${MAX_RATIO}%)"
            $FAILED = $true
        }
    }

    if (-not $FAILED) {
        Write-Host "OK: all files test-ratio compliant"
        return 0
    } else {
        Write-Host ""
        Write-Host "Iron Law 16 violation: inline test code exceeds 30%, migrate to tests/"
        return 1
    }
}

# ===========================================================================
# check-comment-density: Iron Law 21 - comment density check (Warning only)
# ===========================================================================
function Check-CommentDensity {
    param([string]$Dir)

    Write-Host "=== Iron Law 21: Comment Density Check ==="
    Write-Host "Target directory: $Dir"
    Write-Host ""

    $rsFiles = Get-ChildItem -Path $Dir -Filter "*.rs" -Recurse -ErrorAction SilentlyContinue
    if (-not $rsFiles) {
        Write-Host ""
        Write-Host "=== Check complete ==="
        return 0
    }

    $lowDensityFiles = @()

    foreach ($f in $rsFiles) {
        $lines = Get-Content $f.FullName -ErrorAction SilentlyContinue
        $totalLines = $lines.Count
        $commentLines = 0
        $logicLines = 0

        $inTest = $false
        foreach ($line in $lines) {
            $trimmed = $line.Trim()
            # Skip empty lines
            if (-not $trimmed) { continue }
            # Skip lines with only } or ;
            if ($trimmed -eq '}' -or $trimmed -eq ';') { continue }
            # Track #[cfg(test)] blocks
            if ($trimmed -match '^#\[cfg\(test\)\]') { $inTest = $true; continue }
            # Skip test code
            if ($inTest) { continue }

            # Comment line detection
            if ($trimmed -match '^(//|///|//!|/\*)' -or $trimmed -match '\*/') {
                $commentLines++
            }
            $logicLines++
        }

        if ($logicLines -gt 0) {
            $density = [math]::Floor($commentLines * 100 / $logicLines)
        } else {
            $density = 0
        }

        Write-Host "$($f.FullName): $totalLines total, $commentLines comment, $logicLines logic, ${density}% density"

        if ($density -lt 10) {
            $lowDensityFiles += $f.FullName
        }
    }

    if ($lowDensityFiles.Count -gt 0) {
        Write-Host ""
        Write-Host "Warning: files below 10% comment density:"
        foreach ($lf in $lowDensityFiles) {
            Write-Host "  $lf"
        }
        Write-Host ""
        Write-Host "Note: this Warning does not block PR, but reviewers may reject for insufficient comments."
    }

    Write-Host ""
    Write-Host "=== Check complete ==="
    return 0
}

# ===========================================================================
# Main dispatch
# ===========================================================================
switch ($Check) {
    "file-length" {
        $exitCode = Check-FileLength -Dir $TargetDir
        exit $exitCode
    }
    "test-ratio" {
        $exitCode = Check-TestRatio -Dir $TargetDir
        exit $exitCode
    }
    "comment-density" {
        $exitCode = Check-CommentDensity -Dir $TargetDir
        exit $exitCode
    }
}
