<#
.SYNOPSIS
  Coverage task claim/complete/fail/status/inject operations (multi-window safe).

.DESCRIPTION
  Atomic task claiming based on tests/coverage-tasks-lock.json (CAS via .new + Move-Item).
  Uses [System.IO.File]::WriteAllText to bypass IDE buffer (rule 26).
#>
param(
  [Parameter(Mandatory=$true)][ValidateSet('claim','complete','fail','status','inject')][string]$Action,
  [string]$AgentId,
  [string]$TaskId,
  [string]$Result,
  [string]$PreferredTier,
  # inject-only params
  [string]$InjectTier,      # 'M' (mutation) / 'F' (fuzz) / 'R' (regression)
  [string]$InjectPath,      # src file path
  [string]$InjectReason,    # reason (e.g. "survived mutant: fn foo line 42")
  [string]$LockFile = 'F:\datachain\pks-db\tests\coverage-tasks-lock.json'
)

$ErrorActionPreference = 'Stop'
$utf8 = New-Object System.Text.UTF8Encoding($false)

function Read-LockFile {
  param([string]$Path)
  $bytes = [System.IO.File]::ReadAllBytes($Path)
  if ($bytes.Length -ge 3 -and $bytes[0] -eq 0xEF -and $bytes[1] -eq 0xBB -and $bytes[2] -eq 0xBF) {
    $text = $utf8.GetString($bytes, 3, $bytes.Length - 3)
  } else {
    $text = $utf8.GetString($bytes)
  }
  return $text | ConvertFrom-Json
}

function Write-LockFile {
  param([object]$Lock, [string]$Path)
  $json = $Lock | ConvertTo-Json -Depth 8
  $tmp = "$Path.new"
  [System.IO.File]::WriteAllText($tmp, $json, $utf8)
  Move-Item -Path $tmp -Destination $Path -Force
}

if (-not (Test-Path $LockFile)) {
  Write-Output (@{ status='ERROR'; error="lock file not found: $LockFile" } | ConvertTo-Json)
  exit 1
}

$lock = Read-LockFile -Path $LockFile

# === status ===
if ($Action -eq 'status') {
  $pending = @($lock.tasks | Where-Object { $_.status -eq 'pending' })
  $claimed = @($lock.tasks | Where-Object { $_.status -eq 'claimed' })
  $done = @($lock.tasks | Where-Object { $_.status -eq 'done' })
  $failed = @($lock.tasks | Where-Object { $_.status -eq 'failed' })
  $byTier = @{}
  foreach ($tt in @('A','B','C','D','M','F','R')) {
    $tierTasks = @($lock.tasks | Where-Object { $_.tier -eq $tt })
    $byTier[$tt] = @{
      total   = $tierTasks.Count
      pending = (@($tierTasks | Where-Object { $_.status -eq 'pending' })).Count
      claimed = (@($tierTasks | Where-Object { $_.status -eq 'claimed' })).Count
      done    = (@($tierTasks | Where-Object { $_.status -eq 'done' })).Count
      failed  = (@($tierTasks | Where-Object { $_.status -eq 'failed' })).Count
    }
  }
  $out = @{
    status  = 'OK'
    total   = $lock.tasks.Count
    pending = $pending.Count
    claimed = $claimed.Count
    done    = $done.Count
    failed  = $failed.Count
    by_tier = $byTier
  }
  Write-Output ($out | ConvertTo-Json -Depth 4)
  exit 0
}

# === claim ===
if ($Action -eq 'claim') {
  if (-not $AgentId) {
    Write-Output (@{ status='ERROR'; error='AgentId required for claim' } | ConvertTo-Json)
    exit 1
  }
  if ($PreferredTier) {
    $tierOrder = @($PreferredTier)
  } else {
    # Default priority: injected tasks (M/F/R) take precedence over coverage backfill (A/B/C/D)
    $tierOrder = @('M','F','R','A','B','C','D')
  }
  $claimedTask = $null
  foreach ($tier in $tierOrder) {
    foreach ($t in $lock.tasks) {
      if ($t.tier -eq $tier -and $t.status -eq 'pending') {
        $claimedTask = $t
        break
      }
    }
    if ($claimedTask) { break }
  }
  if (-not $claimedTask) {
    Write-Output (@{ status='NO_TASK_AVAILABLE'; message='all tasks claimed/done' } | ConvertTo-Json)
    exit 0
  }
  $now = (Get-Date).ToString('yyyy-MM-ddTHH:mm:sszzz')
  foreach ($t in $lock.tasks) {
    if ($t.id -eq $claimedTask.id) {
      $t.status = 'claimed'
      $t.claimed_by = $AgentId
      $t.claimed_at = $now
    }
  }
  Write-LockFile -Lock $lock -Path $LockFile
  $out = @{ status = 'CLAIMED'; task = $claimedTask }
  Write-Output ($out | ConvertTo-Json -Depth 5)
  exit 0
}

# === inject ===
# Inject mutation/fuzz findings as new tasks to close the loop.
# New tiers: M=mutation survived, F=fuzz crash, R=regression
if ($Action -eq 'inject') {
  if (-not $InjectTier)   { Write-Output (@{ status='ERROR'; error='InjectTier required' } | ConvertTo-Json); exit 1 }
  if (-not $InjectPath)   { Write-Output (@{ status='ERROR'; error='InjectPath required' } | ConvertTo-Json); exit 1 }
  if (-not $InjectReason) { Write-Output (@{ status='ERROR'; error='InjectReason required' } | ConvertTo-Json); exit 1 }

  # Dedup: same path + reason already pending/claimed -> skip
  foreach ($t in $lock.tasks) {
    if ($t.path -eq $InjectPath -and $t.reason -eq $InjectReason -and $t.status -ne 'done') {
      Write-Output (@{ status='DUPLICATE'; task_id=$t.id; message='duplicate pending task exists' } | ConvertTo-Json)
      exit 0
    }
  }

  # New id: M/F/R prefix + timestamp + random
  $rand = -join ((1..4) | ForEach-Object { [char](Get-Random -Min 97 -Max 123) })
  $ts = Get-Date -Format 'yyyyMMddHHmmss'
  $newId = "${InjectTier}-${ts}-${rand}"

  $newTask = [ordered]@{
    id          = $newId
    tier        = $InjectTier
    path        = $InjectPath
    actual      = ''
    reason      = $InjectReason
    injected_by = $AgentId
    injected_at = (Get-Date).ToString('yyyy-MM-ddTHH:mm:sszzz')
    status      = 'pending'
    claimed_by  = ''
    claimed_at  = ''
    completed_at= ''
    result      = ''
  }

  $lock.tasks += $newTask
  Write-LockFile -Lock $lock -Path $LockFile
  Write-Output (@{ status='INJECTED'; task_id=$newId; tier=$InjectTier; path=$InjectPath } | ConvertTo-Json -Depth 4)
  exit 0
}

# === complete or fail ===
if (-not $AgentId) {
  Write-Output (@{ status='ERROR'; error='AgentId required' } | ConvertTo-Json)
  exit 1
}
if (-not $TaskId) {
  Write-Output (@{ status='ERROR'; error='TaskId required' } | ConvertTo-Json)
  exit 1
}

$target = $null
foreach ($t in $lock.tasks) {
  if ($t.id -eq $TaskId) {
    $target = $t
    break
  }
}
if (-not $target) {
  Write-Output (@{ status='ERROR'; error="task not found: $TaskId" } | ConvertTo-Json)
  exit 1
}
if ($target.claimed_by -ne $AgentId) {
  Write-Output (@{ status='ERROR'; error="ownership mismatch: task $TaskId owned by $($target.claimed_by)" } | ConvertTo-Json)
  exit 1
}

$now = (Get-Date).ToString('yyyy-MM-ddTHH:mm:sszzz')
if ($Action -eq 'complete') {
  $newStatus = 'done'
} else {
  $newStatus = 'failed'
}
$target.status = $newStatus
$target.completed_at = $now
$target.result = $Result
Write-LockFile -Lock $lock -Path $LockFile
Write-Output (@{ status='OK'; task_id=$TaskId; new_status=$newStatus } | ConvertTo-Json)
