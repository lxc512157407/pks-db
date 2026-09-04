# fix_ps1_bom.ps1 (2026-09-04): add UTF-8 BOM to PowerShell scripts with Chinese comments.
# Root cause: WinPS 5.1 reads BOM-less .ps1 as ANSI(GBK); UTF-8 CJK 3-byte seqs regroup into
# GBK 2-byte pairs and can swallow a trailing 0x0A newline -> parse errors like "unexpected }".
# Fix: re-save as UTF-8 with BOM (content unchanged). Then validate parse-compile only.
$ErrorActionPreference = 'Stop'
$targets = @(
  'F:\datachain\pks-db\benches\smoke_watch.ps1',
  'F:\datachain\pks-db\benches\nightly_watch.ps1'
)
foreach ($p in $targets) {
  $bytes = [IO.File]::ReadAllBytes($p)
  $head = ($bytes[0..2] | ForEach-Object { $_.ToString('X2') }) -join ' '
  Write-Host "$p head-bytes: $head"
  if ($bytes[0] -eq 0xEF -and $bytes[1] -eq 0xBB -and $bytes[2] -eq 0xBF) {
    Write-Host "  already BOM, skip"
  } else {
    $text = [IO.File]::ReadAllText($p, [Text.UTF8Encoding]::new($false))
    [IO.File]::WriteAllText($p, $text, [Text.UTF8Encoding]::new($true))
    Write-Host "  BOM added"
  }
  # parse-compile validation only (no execution)
  try {
    [scriptblock]::Create([IO.File]::ReadAllText($p)) | Out-Null
    Write-Host "  PARSE_OK"
  } catch {
    Write-Host "  PARSE_FAIL: $($_.Exception.Message)"
  }
}
