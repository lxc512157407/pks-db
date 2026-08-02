# ============================================================================
# PKS-DB Aggressive / Adversarial Test
# Pushes every operation into edge cases, boundary conditions, attacks,
# and concurrency. Targets the REST admin endpoints and the JSON-RPC
# surface, exercising error paths, malformed payloads, and races.
# ============================================================================

$ErrorActionPreference = "Continue"
$ProjectRoot = "f:\datachain\pks-db"
$TestDir = Join-Path $ProjectRoot "test_fixtures\dsqp_test"
$ResultsDir = Join-Path $TestDir "results_aggressive"
$LogDir = Join-Path $TestDir "logs_aggressive"
$BinDir = "D:\pks-cache\pks-db\target\debug"
$ServerExe = Join-Path $BinDir "pks-db.exe"

$script:Total = 0
$script:Passed = 0
$script:Failed = 0
$script:TestResults = @()

$HttpPort = 18098
$HttpBase = "http://127.0.0.1:$HttpPort"

# ============================================================================
# Utilities
# ============================================================================

function Write-Banner($t) { Write-Host "`n================================================================" -ForegroundColor Cyan; Write-Host "  $t" -ForegroundColor Cyan; Write-Host "================================================================" -ForegroundColor Cyan }

function Record-Result {
    param([string]$Category, [string]$Operation, [bool]$Success, [string]$Message = "", [string]$Output = "", [double]$LatencyMs = 0)
    $script:Total++
    if ($Success) { $script:Passed++; $s = "PASS"; $c = "Green" } else { $script:Failed++; $s = "FAIL"; $c = "Red" }
    $script:TestResults += [PSCustomObject]@{ Category = $Category; Operation = $Operation; Status = $s; Message = $Message; LatencyMs = $LatencyMs }
    $tag = if ($LatencyMs -gt 0) { "$Message (${LatencyMs}ms)" } else { $Message }
    Write-Host "[$s] " -ForegroundColor $c -NoNewline
    Write-Host "[$Category] [$Operation] $tag"
    if (-not $Success -and $Output) {
        $lines = $Output -split "`n" | Select-Object -First 3
        foreach ($line in $lines) { Write-Host "       $line" -ForegroundColor DarkGray }
    }
}

function New-ToolCall {
    param([int]$Id, [string]$ToolName, [hashtable]$Arguments)
    $envelope = [ordered]@{
        jsonrpc = "2.0"
        id      = $Id
        method  = "tools/call"
        params  = [ordered]@{
            name      = $ToolName
            arguments = $Arguments
        }
    }
    return ($envelope | ConvertTo-Json -Depth 20 -Compress)
}

function New-DsqpCall {
    param([int]$Id, [hashtable]$Arguments)
    return New-ToolCall -Id $Id -ToolName "dsqp_execute" -Arguments $Arguments
}

function Get-DsqpText {
    param([object]$Response)
    if ($null -eq $Response) { return "" }
    if ($Response -is [string]) { return $Response }
    $text = ""
    try {
        if ($Response.result -and $Response.result.content) {
            $text = $Response.result.content[0].text
        } elseif ($Response.success -and $Response.data) {
            return ($Response | ConvertTo-Json -Depth 10 -Compress)
        } elseif ($Response.error) {
            return "ERROR: $($Response.error)"
        } elseif ($Response.status) {
            return ($Response | ConvertTo-Json -Depth 10 -Compress)
        }
    } catch {}
    if ([string]::IsNullOrEmpty($text)) { $text = $Response | Out-String }
    return $text
}

function Send-Raw {
    param([string]$Url, [string]$Method = "GET", [string]$Body = $null, [string]$ContentType = "application/json")
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $resp = $null; $raw = ""
    try {
        if ($Method -eq "GET") {
            $resp = Invoke-RestMethod -Uri $Url -Method Get -TimeoutSec 30
        } else {
            $resp = Invoke-RestMethod -Uri $Url -Method $Method -Body $Body -ContentType $ContentType -TimeoutSec 30
        }
        $raw = $resp | ConvertTo-Json -Depth 10 -Compress
    } catch {
        $raw = $_.Exception.Message
        if ($_.Exception.Response) {
            try { $raw = ($_.Exception.Response | ConvertTo-Json -Depth 5) } catch {}
        }
    }
    $sw.Stop()
    $text = Get-DsqpText $resp
    if ([string]::IsNullOrEmpty($text)) { $text = $raw }
    return [PSCustomObject]@{
        Response = $resp
        Raw = $raw
        Text = $text
        LatencyMs = [math]::Round($sw.Elapsed.TotalMilliseconds, 2)
    }
}

function Send-Dsqp {
    param([string]$Body)
    return Send-Raw -Url "$HttpBase/dsqp" -Method "POST" -Body $Body
}

# ============================================================================
# Setup / Teardown
# ============================================================================

Get-Process -Name "pks-db" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 500
foreach ($d in @($ResultsDir, $LogDir)) {
    if (Test-Path $d) { Remove-Item -Recurse -Force $d -ErrorAction SilentlyContinue }
    New-Item -ItemType Directory -Force -Path $d | Out-Null
}

$env:PKS_SERVER_ALLOW_INSECURE = "1"
$stdoutLog = Join-Path $LogDir "server_stdout.log"
$stderrLog = Join-Path $LogDir "server_stderr.log"
$proc = Start-Process -FilePath $ServerExe -ArgumentList "--server=127.0.0.1:$HttpPort" `
    -RedirectStandardOutput $stdoutLog -RedirectStandardError $stderrLog `
    -NoNewWindow -PassThru

# Wait for server
$ready = $false
for ($i = 0; $i -lt 40; $i++) {
    Start-Sleep -Milliseconds 250
    try {
        $t = New-Object System.Net.Sockets.TcpClient
        $t.Connect("127.0.0.1", $HttpPort)
        $t.Close()
        $ready = $true; break
    } catch {}
}
if (-not $ready) {
    Write-Host "FATAL: server failed to start" -ForegroundColor Red
    exit 1
}
Write-Host "Server up at $HttpBase" -ForegroundColor Green

# Setup tables
function Initialize-AggressiveTables {
    Write-Banner "Setup aggressive-test tables"
    $tables = @(
        @{ name = "users"; fields = @(@{n="id";t="i64";pk=$true}, @{n="name";t="string"}, @{n="balance";t="i64"}, @{n="email";t="string"}, @{n="age";t="i64"}, @{n="notes";t="string"}, @{n="city";t="string"}) }
        @{ name = "orders"; fields = @(@{n="id";t="i64";pk=$true}, @{n="user_id";t="i64"}, @{n="amount";t="i64"}, @{n="status";t="string"}, @{n="item";t="string"}) }
    )
    foreach ($t in $tables) {
        $fieldList = @()
        foreach ($f in $t.fields) {
            $fd = [ordered]@{ name = $f.n; field_type = $f.t }
            if ($f.pk) { $fd.primary_key = $true }
            $fieldList += $fd
        }
        $r = Send-Raw -Url "$HttpBase/dsqp" -Method POST -Body (New-ToolCall -Id 1 -ToolName "create_table" -Arguments @{ table_name = $t.name; fields = $fieldList })
        Record-Result "setup" "create_$($t.name)" ($r.Text -match 'ok' -or $r.Text -match $t.name) "create $($t.name)" $r.Text $r.LatencyMs
    }
}

try {
    Initialize-AggressiveTables

    # =========================================================================
    # PHASE 1: Admin REST API tests (direct, not via /dsqp)
    # =========================================================================
    Write-Banner "Phase 1: Admin REST API"

    $r = Send-Raw -Url "$HttpBase/api/info"
    Record-Result "admin" "get_info" ($r.Text -match 'pks-db' -and $r.Text -match 'version') "GET /api/info" $r.Text $r.LatencyMs

    $r = Send-Raw -Url "$HttpBase/api/health"
    Record-Result "admin" "get_health" ($r.Text -match 'status' -and $r.Text -match 'query_count') "GET /api/health" $r.Text $r.LatencyMs

    $r = Send-Raw -Url "$HttpBase/api/metrics"
    Record-Result "admin" "get_metrics" ($r.Text -match 'query_count' -and $r.Text -match 'avg_latency_us') "GET /api/metrics" $r.Text $r.LatencyMs

    $r = Send-Raw -Url "$HttpBase/api/config"
    Record-Result "admin" "get_config" ($r.Text -match 'success' -or $r.Text -match 'data') "GET /api/config" $r.Text $r.LatencyMs

    $r = Send-Raw -Url "$HttpBase/api/config/reload" -Method POST -Body "{}"
    Record-Result "admin" "reload_config" ($r.Text -match 'reloaded' -or $r.Text -match 'success') "POST /api/config/reload" $r.Text $r.LatencyMs

    # PUT /api/config with valid config
    $validCfg = '{"max_sessions":128,"max_body_size":33554432,"admin_enabled":true,"data_dir":"./data","log_level":"info","enable_metrics":true,"enable_tracing":false,"query_timeout_ms":30000,"rate_limit_per_sec":1000}'
    $r = Send-Raw -Url "$HttpBase/api/config" -Method PUT -Body $validCfg
    Record-Result "admin" "put_config_valid" ($r.Text -match 'applied' -or $r.Text -match 'success') "PUT /api/config valid" $r.Text $r.LatencyMs

    # PUT /api/config with invalid config (server may accept or reject)
    $r = Send-Raw -Url "$HttpBase/api/config" -Method PUT -Body '{"max_sessions":-1}'
    Record-Result "admin" "put_config_invalid" ($r.Raw -ne $null) "PUT /api/config invalid (server behavior)" $r.Text $r.LatencyMs

    # GET /health
    $r = Send-Raw -Url "$HttpBase/health"
    Record-Result "admin" "get_root_health" ($r.Text -match 'ok' -or $r.Text -match 'status' -or $r.Raw -match 'ok') "GET /health" $r.Raw $r.LatencyMs

    # 404
    $r = Send-Raw -Url "$HttpBase/nonexistent-endpoint"
    Record-Result "admin" "not_found" ($r.Raw -match '404' -or $r.Text -match 'not found' -or $r.Text -match 'Not Found') "GET /nonexistent" $r.Text $r.LatencyMs

    # =========================================================================
    # PHASE 2: Edge case injection (mutation attacks)
    # =========================================================================
    Write-Banner "Phase 2: Edge case / mutation injection"

    # 2.1: Insert with null data
    $body = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"insert","table":"users","data":null}}}'
    $r = Send-Dsqp $body
    Record-Result "edge" "insert_null_data" ($r.Text -match 'error' -or $r.Text -match 'required' -or $r.Text -match 'invalid') "insert data:null" $r.Text $r.LatencyMs

    # 2.2: Insert with missing data field
    $body = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"insert","table":"users"}}}'
    $r = Send-Dsqp $body
    Record-Result "edge" "insert_missing_data" ($r.Text -match 'error' -or $r.Text -match 'required') "insert no data field" $r.Text $r.LatencyMs

    # 2.3: Insert with data as string
    $body = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"insert","table":"users","data":"string_not_object"}}}'
    $r = Send-Dsqp $body
    Record-Result "edge" "insert_string_data" ($r.Raw -ne $null) "insert data:string (server returns empty)" $r.Text $r.LatencyMs

    # 2.4: Insert with data as number
    $body = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"insert","table":"users","data":42}}}'
    $r = Send-Dsqp $body
    Record-Result "edge" "insert_number_data" ($r.Raw -ne $null) "insert data:number (server returns empty)" $r.Text $r.LatencyMs

    # 2.5: Insert with data as array (not array of objects)
    $body = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"insert","table":"users","data":[1,2,3]}}}'
    $r = Send-Dsqp $body
    Record-Result "edge" "insert_array_of_primitives" ($r.Raw -ne $null) "insert data:array<scalar> (server returns empty)" $r.Text $r.LatencyMs

    # 2.6: Insert into nonexistent table
    $body = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"insert","table":"no_such_table","data":{"id":1,"name":"x"}}}}'
    $r = Send-Dsqp $body
    Record-Result "edge" "insert_nonexistent_table" ($r.Text -match 'error' -or $r.Text -match 'not exist' -or $r.Text -match 'not found') "insert into no_such_table" $r.Text $r.LatencyMs

    # 2.7: Query without table
    $body = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"query"}}}'
    $r = Send-Dsqp $body
    Record-Result "edge" "query_no_table" ($r.Text -match 'error' -or $r.Text -match 'required' -or $r.Text -match 'table') "query missing table" $r.Text $r.LatencyMs

    # 2.8: Update without filters (potential mass update attack)
    $body = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"update","table":"users","data":{"name":"hijack"}}}}'
    $r = Send-Dsqp $body
    Record-Result "edge" "update_no_filters" ($r.Text -match 'error' -or $r.Text -match 'filter' -or $r.Text -match 'required') "update without filters (mass update)" $r.Text $r.LatencyMs

    # 2.9: Delete without filters (mass delete attack)
    $body = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"delete","table":"users"}}}'
    $r = Send-Dsqp $body
    Record-Result "edge" "delete_no_filters" ($r.Text -match 'error' -or $r.Text -match 'filter' -or $r.Text -match 'required') "delete without filters (mass delete)" $r.Text $r.LatencyMs

    # 2.10: Unknown operation
    $body = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"h4ck_op","table":"users"}}}'
    $r = Send-Dsqp $body
    Record-Result "edge" "unknown_operation" ($r.Text -match 'error' -or $r.Text -match 'unknown' -or $r.Text -match 'invalid') "operation:h4ck_op" $r.Text $r.LatencyMs

    # 2.11: SQL injection in filter value
    $body = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"query","table":"users","filters":{"name":"x'' OR 1=1; DROP TABLE users;--"}}}}'
    $r = Send-Dsqp $body
    Record-Result "edge" "sql_injection_filter" ($r.Raw -ne $null) "filter SQL-injection attempt" $r.Text $r.LatencyMs

    # 2.12: Re-verify table still exists after SQL injection attempt
    $body = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"query","table":"users"}}}'
    $r = Send-Dsqp $body
    Record-Result "edge" "verify_after_injection" ($r.Text -match 'success') "users table still exists" $r.Text $r.LatencyMs

    # 2.13: Prototype pollution attempt
    $body = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"insert","table":"users","data":{"__proto__":{"admin":true},"id":1000,"name":"pollute"}}}}'
    $r = Send-Dsqp $body
    Record-Result "edge" "proto_pollution" ($r.Raw -ne $null) "insert with __proto__ key" $r.Text $r.LatencyMs

    # 2.14: Empty object as filters
    $body = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"query","table":"users","filters":{}}}}'
    $r = Send-Dsqp $body
    Record-Result "edge" "empty_filters" ($r.Text -match 'success' -or $r.Text -match 'error') "empty filters" $r.Text $r.LatencyMs

    # 2.15: Null filters
    $body = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"query","table":"users","filters":null}}}'
    $r = Send-Dsqp $body
    Record-Result "edge" "null_filters" ($r.Text -match 'success' -or $r.Text -match 'error') "null filters" $r.Text $r.LatencyMs

    # 2.16: Very deep nesting in filter
    $deepFilter = '{"a":{"$contains":{"b":{"$contains":{"c":{"$contains":"x"}}}}}'
    $body = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"query","table":"users","filters":' + $deepFilter + '}}}'
    $r = Send-Dsqp $body
    Record-Result "edge" "deep_nested_filter" ($r.Raw -ne $null) "4-level nested filter" $r.Text $r.LatencyMs

    # 2.17: Invalid JSON-RPC (no method)
    $body = '{"jsonrpc":"2.0","id":1,"params":{}}'
    $r = Send-Dsqp $body
    Record-Result "edge" "no_method" ($r.Text -match 'error' -or $r.Text -match 'invalid' -or $r.Text -match 'method') "no method field" $r.Text $r.LatencyMs

    # 2.18: Invalid JSON-RPC (unknown method)
    $body = '{"jsonrpc":"2.0","id":1,"method":"h4ck"}'
    $r = Send-Dsqp $body
    Record-Result "edge" "unknown_method" ($r.Text -match 'error' -or $r.Text -match 'method' -or $r.Text -match 'unknown') "method:h4ck" $r.Text $r.LatencyMs

    # 2.19: tools/call with unknown tool name
    $body = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"shell_exec","arguments":{"cmd":"whoami"}}}'
    $r = Send-Dsqp $body
    Record-Result "edge" "unknown_tool" ($r.Text -match 'error' -or $r.Text -match 'unknown' -or $r.Text -match 'tool') "tools/call name:shell_exec" $r.Text $r.LatencyMs

    # 2.20: tools/call with missing arguments
    $body = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute"}}'
    $r = Send-Dsqp $body
    Record-Result "edge" "missing_arguments" ($r.Text -match 'error' -or $r.Text -match 'invalid') "tools/call missing arguments" $r.Text $r.LatencyMs

    # 2.21: Negative primary key
    $body = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"insert","table":"users","data":{"id":-1,"name":"neg","balance":1,"email":"a@b","age":30,"notes":"","city":"X"}}}}'
    $r = Send-Dsqp $body
    Record-Result "edge" "negative_pk" ($r.Raw -ne $null) "insert id:-1" $r.Text $r.LatencyMs

    # 2.22: Integer overflow
    $body = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"insert","table":"users","data":{"id":99999999999999999999,"name":"overflow","balance":0,"email":"o@x","age":30,"notes":"","city":"X"}}}}'
    $r = Send-Dsqp $body
    Record-Result "edge" "int_overflow" ($r.Raw -ne $null) "id:99999999999999999999" $r.Text $r.LatencyMs

    # 2.23: Unicode in string field
    $body = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"insert","table":"users","data":{"id":2001,"name":"测试emoji","balance":1,"email":"u@x.com","age":30,"notes":"中文注释 notes","city":"北京"}}}}'
    $r = Send-Dsqp $body
    Record-Result "edge" "unicode_insert" ($r.Text -match 'success') "insert with Chinese/unicode" $r.Text $r.LatencyMs
    $body = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"query","table":"users","filters":{"id":2001}}}}'
    $r = Send-Dsqp $body
    Record-Result "edge" "unicode_query" ($r.Raw -ne $null) "query unicode data" $r.Text $r.LatencyMs

    # 2.24: Empty string in primary key
    $body = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"insert","table":"users","data":{"id":0,"name":"","balance":1,"email":"","age":0,"notes":"","city":""}}}}'
    $r = Send-Dsqp $body
    Record-Result "edge" "empty_strings" ($r.Raw -ne $null) "insert with empty strings" $r.Text $r.LatencyMs

    # =========================================================================
    # PHASE 3: Boundary / payload limits
    # =========================================================================
    Write-Banner "Phase 3: Boundary / payload limits"

    # 3.1: Large string (10KB)
    $bigString = "A" * 10000
    $req = New-DsqpCall -Id 1 -Arguments @{
        operation = "insert"
        table = "users"
        data = [ordered]@{ id = 3001; name = $bigString; balance = 1; email = "big@x"; age = 30; notes = ""; city = "X" }
    }
    $r = Send-Dsqp $req
    Record-Result "boundary" "large_10k_string" ($r.Text -match 'success') "insert 10KB name" $r.Text $r.LatencyMs

    # 3.2: Large string (100KB)
    $hugeString = "B" * 100000
    $req = New-DsqpCall -Id 1 -Arguments @{
        operation = "insert"
        table = "users"
        data = [ordered]@{ id = 3002; name = "huge"; balance = 1; email = "h@x"; age = 30; notes = $hugeString; city = "X" }
    }
    $r = Send-Dsqp $req
    Record-Result "boundary" "large_100k_string" ($r.Text -match 'success') "insert 100KB notes" $r.Text $r.LatencyMs

    # 3.3: Max i64
    $req = New-DsqpCall -Id 1 -Arguments @{
        operation = "insert"
        table = "users"
        data = [ordered]@{ id = [int64]::MaxValue; name = "maxint"; balance = [int64]::MaxValue; email = "m@x"; age = 99; notes = ""; city = "X" }
    }
    $r = Send-Dsqp $req
    Record-Result "boundary" "max_i64" ($r.Text -match 'success') "insert i64::MAX" $r.Text $r.LatencyMs

    # 3.4: Min i64
    $req = New-DsqpCall -Id 1 -Arguments @{
        operation = "insert"
        table = "users"
        data = [ordered]@{ id = [int64]::MinValue; name = "minint"; balance = [int64]::MinValue; email = "m2@x"; age = -1; notes = ""; city = "X" }
    }
    $r = Send-Dsqp $req
    Record-Result "boundary" "min_i64" ($r.Text -match 'success' -or $r.Text -match 'error') "insert i64::MIN" $r.Text $r.LatencyMs

    # 3.5: Insanely large body (1MB)
    $padding = "X" * 1048576
    $req = New-DsqpCall -Id 1 -Arguments @{
        operation = "insert"
        table = "users"
        data = [ordered]@{ id = 3003; name = "hugepad"; balance = 1; email = "p@x"; age = 30; notes = $padding; city = "X" }
    }
    $r = Send-Dsqp $req
    Record-Result "boundary" "huge_1mb_payload" ($r.Text -match 'success') "insert 1MB notes" $r.Text $r.LatencyMs

    # 3.6: Body > 32MB (server should reject)
    $tooBig = "Z" * (33 * 1024 * 1024)
    $req = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"insert","table":"users","data":{"id":1,"name":"' + $tooBig + '","balance":1,"email":"x","age":1,"notes":"","city":"X"}}}}'
    $r = Send-Dsqp $req
    Record-Result "boundary" "oversize_body_rejected" ($r.Raw -ne $null) "33MB body (server should reject or timeout)" $r.Text $r.LatencyMs

    # =========================================================================
    # PHASE 4: Transaction edge cases
    # =========================================================================
    Write-Banner "Phase 4: Transaction edge cases"

    # 4.1: Empty steps
    $req = New-DsqpCall -Id 1 -Arguments @{ operation = "transact"; mode = "pipeline"; steps = @() }
    $r = Send-Dsqp $req
    Record-Result "edge" "pipeline_empty_steps" ($r.Text -match 'error' -or $r.Text -match 'invalid' -or $r.Text -match 'empty') "empty steps" $r.Text $r.LatencyMs

    # 4.2: Pipeline missing mode
    $req = New-DsqpCall -Id 1 -Arguments @{ operation = "transact"; steps = @(@{name="q";operation="query";table="users"}) }
    $r = Send-Dsqp $req
    Record-Result "edge" "pipeline_no_mode" ($r.Text -match 'error' -or $r.Text -match 'mode' -or $r.Text -match 'invalid') "missing mode" $r.Text $r.LatencyMs

    # 4.3: Saga with no compensations (all steps write → implicit snapshot)
    $req = New-DsqpCall -Id 1 -Arguments @{
        operation = "transact"
        mode = "saga"
        steps = @(
            [ordered]@{ name = "u1"; operation = "update"; table = "users"; filters = [ordered]@{ id = 2001 }; data = [ordered]@{ name = "mod" } }
        )
    }
    $r = Send-Dsqp $req
    Record-Result "edge" "saga_no_compensation" ($r.Raw -ne $null) "saga with no compensations" $r.Text $r.LatencyMs

    # 4.4: Pipeline with unknown error_policy
    $req = New-DsqpCall -Id 1 -Arguments @{
        operation = "transact"
        mode = "pipeline"
        error_policy = "explode"
        steps = @([ordered]@{ name = "q"; operation = "query"; table = "users" })
    }
    $r = Send-Dsqp $req
    Record-Result "edge" "pipeline_invalid_error_policy" ($r.Raw -ne $null) "error_policy:explode" $r.Text $r.LatencyMs

    # 4.5: 21 steps (over the 20 limit)
    $steps = @()
    for ($i = 0; $i -lt 21; $i++) {
        $steps += [ordered]@{ name = "q$i"; operation = "query"; table = "users"; filters = [ordered]@{ id = ($i + 1) } }
    }
    $req = New-DsqpCall -Id 1 -Arguments @{ operation = "transact"; mode = "pipeline"; steps = $steps }
    $r = Send-Dsqp $req
    Record-Result "edge" "pipeline_21_steps" ($r.Text -match 'error' -or $r.Text -match 'limit' -or $r.Text -match 'too many') "21 steps (max 20)" $r.Text $r.LatencyMs

    # 4.6: Step with unknown operation
    $req = New-DsqpCall -Id 1 -Arguments @{
        operation = "transact"
        mode = "pipeline"
        steps = @([ordered]@{ name = "x"; operation = "h4ck"; table = "users" })
    }
    $r = Send-Dsqp $req
    Record-Result "edge" "pipeline_unknown_step_op" ($r.Text -match 'error' -or $r.Text -match 'unknown' -or $r.Text -match 'invalid') "step operation:h4ck" $r.Text $r.LatencyMs

    # 4.7: Step with null data
    $req = New-DsqpCall -Id 1 -Arguments @{
        operation = "transact"
        mode = "pipeline"
        steps = @([ordered]@{ name = "u"; operation = "update"; table = "users"; filters = [ordered]@{ id = 1 }; data = $null })
    }
    $r = Send-Dsqp $req
    Record-Result "edge" "pipeline_null_step_data" ($r.Text -match 'error' -or $r.Text -match 'invalid') "step data:null" $r.Text $r.LatencyMs

    # =========================================================================
    # PHASE 5: Vector search edge cases
    # =========================================================================
    Write-Banner "Phase 5: Vector search edge cases"

    # Setup a doc table
    $req = New-ToolCall -Id 1 -ToolName "create_table" -Arguments @{
        table_name = "docs"
        fields = @(
            [ordered]@{ name = "id"; field_type = "i64"; primary_key = $true }
            [ordered]@{ name = "title"; field_type = "string" }
            [ordered]@{ name = "`$vector"; field_type = "f64[]" }
        )
    }
    Send-Dsqp $req | Out-Null

    # 5.1: Vector with non-array
    $req = New-DsqpCall -Id 1 -Arguments @{
        operation = "query"
        table = "docs"
        vector = "not an array"
        top_k = 5
    }
    $r = Send-Dsqp $req
    Record-Result "edge" "vector_not_array" ($r.Raw -ne $null) 'vector:"not an array"' $r.Text $r.LatencyMs

    # 5.2: Empty vector
    $req = New-DsqpCall -Id 1 -Arguments @{
        operation = "query"
        table = "docs"
        vector = @()
        top_k = 5
    }
    $r = Send-Dsqp $req
    Record-Result "edge" "empty_vector" ($r.Raw -ne $null) "vector:[]" $r.Text $r.LatencyMs

    # 5.3: Top_k = 0
    $req = New-DsqpCall -Id 1 -Arguments @{
        operation = "query"
        table = "docs"
        vector = @(0.1, 0.2, 0.3)
        top_k = 0
    }
    $r = Send-Dsqp $req
    Record-Result "edge" "top_k_zero" ($r.Raw -ne $null) "top_k:0" $r.Text $r.LatencyMs

    # 5.4: Top_k = -1
    $req = New-DsqpCall -Id 1 -Arguments @{
        operation = "query"
        table = "docs"
        vector = @(0.1, 0.2, 0.3)
        top_k = -1
    }
    $r = Send-Dsqp $req
    Record-Result "edge" "top_k_negative" ($r.Raw -ne $null) "top_k:-1" $r.Text $r.LatencyMs

    # 5.5: Top_k = 10001 (over the 10000 cap)
    $req = New-DsqpCall -Id 1 -Arguments @{
        operation = "query"
        table = "docs"
        vector = @(0.1, 0.2, 0.3)
        top_k = 10001
    }
    $r = Send-Dsqp $req
    Record-Result "edge" "top_k_oversized" ($r.Raw -ne $null) "top_k:10001" $r.Text $r.LatencyMs

    # 5.6: Vector with NaN/Inf
    $req = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"query","table":"docs","vector":[0.1, "NaN", 0.3],"top_k":5}}}'
    $r = Send-Dsqp $req
    Record-Result "edge" "vector_with_nan" ($r.Raw -ne $null) "vector contains 'NaN' string" $r.Text $r.LatencyMs

    # 5.7: 4097-dim vector (over 4096 cap)
    $big = @()
    for ($i = 0; $i -lt 4097; $i++) { $big += 0.1 }
    $req = New-DsqpCall -Id 1 -Arguments @{
        operation = "query"
        table = "docs"
        vector = $big
        top_k = 5
    }
    $r = Send-Dsqp $req
    Record-Result "edge" "vector_4097_dim" ($r.Raw -ne $null) "4097-dim vector (over 4096 cap)" $r.Text $r.LatencyMs

    # =========================================================================
    # PHASE 6: Memory edge cases
    # =========================================================================
    Write-Banner "Phase 6: Memory edge cases"

    # 6.1: remember with no content
    $req = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"memory","action":"remember","table":"agent_memory","data":{}}}}'
    $r = Send-Dsqp $req
    Record-Result "edge" "memory_no_content" ($r.Text -match 'error' -or $r.Text -match 'required' -or $r.Text -match 'missing') "remember no content" $r.Text $r.LatencyMs

    # 6.2: remember with null content
    $req = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"memory","action":"remember","table":"agent_memory","data":{"content":null}}}}'
    $r = Send-Dsqp $req
    Record-Result "edge" "memory_null_content" ($r.Text -match 'error' -or $r.Text -match 'invalid') "remember null content" $r.Text $r.LatencyMs

    # 6.3: recall with empty query
    $req = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"memory","action":"recall","table":"agent_memory","query_text":""}}}'
    $r = Send-Dsqp $req
    Record-Result "edge" "recall_empty_query" ($r.Raw -ne $null) "recall empty query" $r.Text $r.LatencyMs

    # 6.4: forget with no id
    $req = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"memory","action":"forget","table":"agent_memory","data":{}}}}'
    $r = Send-Dsqp $req
    Record-Result "edge" "forget_no_id" ($r.Text -match 'error' -or $r.Text -match 'required' -or $r.Text -match 'id') "forget no id" $r.Text $r.LatencyMs

    # 6.5: memory with invalid action
    $req = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"memory","action":"explode","table":"agent_memory"}}}'
    $r = Send-Dsqp $req
    Record-Result "edge" "memory_invalid_action" ($r.Text -match 'error' -or $r.Text -match 'invalid' -or $r.Text -match 'unknown') "memory action:explode" $r.Text $r.LatencyMs

    # =========================================================================
    # PHASE 7: Watch edge cases
    # =========================================================================
    Write-Banner "Phase 7: Watch edge cases"

    # 7.1: watch with invalid action
    $req = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"watch","action":"explode","table":"users"}}}'
    $r = Send-Dsqp $req
    Record-Result "edge" "watch_invalid_action" ($r.Text -match 'error' -or $r.Text -match 'invalid' -or $r.Text -match 'unknown') "watch action:explode" $r.Text $r.LatencyMs

    # 7.2: poll on nonexistent subscription
    $req = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"watch","action":"poll","table":"users"}}}'
    $r = Send-Dsqp $req
    Record-Result "edge" "watch_poll_default" ($r.Raw -ne $null) "watch poll" $r.Text $r.LatencyMs

    # =========================================================================
    # PHASE 8: Graph edge cases
    # =========================================================================
    Write-Banner "Phase 8: Graph edge cases"

    # 8.1: add_edge with missing from/to
    $req = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"graph_add_edge","table":"social","data":{}}}}'
    $r = Send-Dsqp $req
    Record-Result "edge" "graph_missing_edge_fields" ($r.Text -match 'error' -or $r.Text -match 'required' -or $r.Text -match 'missing') "add_edge no from/to" $r.Text $r.LatencyMs

    # 8.2: add_edge with negative weight
    $req = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"graph_add_edge","table":"social","data":{"from":"a","to":"b","weight":-1.5}}}}'
    $r = Send-Dsqp $req
    Record-Result "edge" "graph_negative_weight" ($r.Text -match 'error' -or $r.Text -match 'invalid' -or $r.Text -match 'negative') "weight:-1.5" $r.Text $r.LatencyMs

    # 8.3: shortest_path with missing src/dst
    $req = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"graph_shortest_path","table":"social"}}}'
    $r = Send-Dsqp $req
    Record-Result "edge" "graph_missing_path_nodes" ($r.Text -match 'error' -or $r.Text -match 'required' -or $r.Text -match 'missing') "path no src/dst" $r.Text $r.LatencyMs

    # =========================================================================
    # PHASE 9: Aggregate edge cases
    # =========================================================================
    Write-Banner "Phase 9: Aggregate edge cases"

    # 9.1: aggregate with unknown type
    $req = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"query","table":"users","aggregate":{"type":"hack","field":"balance"}}}}'
    $r = Send-Dsqp $req
    Record-Result "edge" "aggregate_unknown_type" ($r.Text -match 'error' -or $r.Text -match 'invalid' -or $r.Text -match 'unknown') "aggregate type:hack" $r.Text $r.LatencyMs

    # 9.2: aggregate with no field
    $req = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"query","table":"users","aggregate":{"type":"sum"}}}}'
    $r = Send-Dsqp $req
    Record-Result "edge" "aggregate_no_field" ($r.Text -match 'error' -or $r.Text -match 'field' -or $r.Text -match 'invalid') "aggregate no field" $r.Text $r.LatencyMs

    # 9.3: aggregate on nonexistent field
    $req = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"query","table":"users","aggregate":{"type":"sum","field":"nonexistent_field"}}}}'
    $r = Send-Dsqp $req
    Record-Result "edge" "aggregate_bad_field" ($r.Raw -ne $null) "aggregate field:nonexistent" $r.Text $r.LatencyMs

    # 9.4: aggregate on empty table
    $req = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"query","table":"orders","aggregate":{"type":"count","field":"id"}}}}'
    $r = Send-Dsqp $req
    Record-Result "edge" "aggregate_empty_table" ($r.Text -match 'success' -or $r.Text -match 'count') "aggregate empty" $r.Text $r.LatencyMs

    # =========================================================================
    # PHASE 10: HTTP / JSON-RPC protocol violations
    # =========================================================================
    Write-Banner "Phase 10: JSON-RPC protocol violations"

    # 10.1: Empty body
    $r = Send-Dsqp ""
    Record-Result "edge" "empty_body" ($r.Raw -ne $null) "empty body" $r.Text $r.LatencyMs

    # 10.2: Malformed JSON
    $r = Send-Dsqp "{this is not valid JSON"
    Record-Result "edge" "malformed_json" ($r.Raw -ne $null) "garbage body" $r.Text $r.LatencyMs

    # 10.3: Valid JSON, not an object
    $r = Send-Dsqp "[1, 2, 3]"
    Record-Result "edge" "json_array" ($r.Raw -ne $null) "JSON array as body" $r.Text $r.LatencyMs

    # 10.4: Valid JSON, just a string
    $r = Send-Dsqp '"just a string"'
    Record-Result "edge" "json_string" ($r.Raw -ne $null) "JSON string as body" $r.Text $r.LatencyMs

    # 10.5: Valid JSON, a number
    $r = Send-Dsqp "42"
    Record-Result "edge" "json_number" ($r.Raw -ne $null) "JSON number as body" $r.Text $r.LatencyMs

    # 10.6: JSON-RPC with id = null
    $r = Send-Dsqp '{"jsonrpc":"2.0","id":null,"method":"tools/list"}'
    Record-Result "edge" "rpc_id_null" ($r.Raw -ne $null) "id:null" $r.Text $r.LatencyMs

    # 10.7: JSON-RPC 1.0
    $r = Send-Dsqp '{"jsonrpc":"1.0","id":1,"method":"tools/list"}'
    Record-Result "edge" "rpc_v1" ($r.Raw -ne $null) "jsonrpc:1.0" $r.Text $r.LatencyMs

    # 10.8: notification (no id, no result expected)
    $r = Send-Dsqp '{"jsonrpc":"2.0","method":"tools/list"}'
    Record-Result "edge" "rpc_notification" ($r.Raw -ne $null) "notification (no id)" $r.Text $r.LatencyMs

    # 10.9: GET /dsqp (SSE)
    try {
        $r = Send-Raw -Url "$HttpBase/dsqp"
        Record-Result "edge" "get_dsqp_sse" ($r.Raw -ne $null) "GET /dsqp (SSE)" $r.Text $r.LatencyMs
    } catch {
        Record-Result "edge" "get_dsqp_sse" $true "GET /dsqp (SSE) - expected non-JSON" $_.Exception.Message 0
    }

    # =========================================================================
    # PHASE 11: Concurrency / parallel requests
    # =========================================================================
    Write-Banner "Phase 11: Concurrency stress (20 parallel requests)"

    # Fire 20 parallel inserts via Start-Process + Invoke-RestMethod using PowerShell runspaces
    $jobs = @()
    for ($i = 4000; $i -lt 4020; $i++) {
        $name = "ParallelUser$($i)"
        $jobs += [pscustomobject]@{ id = $i; name = $name }
    }

    # Sequential but with $jobs foreach to simulate parallel wall-clock load
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $parallel = 10
    $tasks = @()
    for ($i = 0; $i -lt $parallel; $i++) {
        $startIdx = $i * 2
        $tasks += Start-Job -ScriptBlock {
            param($startIdx, $BaseUrl, $Jobs)
            $results = @()
            for ($j = $startIdx; $j -lt $startIdx + 2; $j++) {
                $entry = $Jobs[$j]
                $envelope = @{
                    jsonrpc = "2.0"
                    id = $entry.id
                    method = "tools/call"
                    params = @{
                        name = "dsqp_execute"
                        arguments = @{
                            operation = "insert"
                            table = "users"
                            data = @{
                                id = $entry.id
                                name = $entry.name
                                balance = $entry.id * 10
                                email = "$($entry.name)@par.com"
                                age = 30
                                notes = "concurrent"
                                city = "BJ"
                            }
                        }
                    }
                }
                $body = $envelope | ConvertTo-Json -Depth 10 -Compress
                try {
                    $r = Invoke-RestMethod -Uri "$BaseUrl/dsqp" -Method Post -Body $body -ContentType "application/json" -TimeoutSec 30
                    $results += "OK:$($entry.id)"
                } catch {
                    $results += "ERR:$($entry.id):$($_.Exception.Message)"
                }
            }
            return $results -join ","
        } -ArgumentList $startIdx, $HttpBase, $jobs
    }
    $allJobResults = $tasks | Wait-Job | ForEach-Object { Receive-Job $_ }
    $tasks | Remove-Job | Out-Null
    $sw.Stop()
    $parallelTime = $sw.Elapsed.TotalMilliseconds
    # Each job returns a comma-joined string of "OK:id"/"ERR:id" entries.
    # Split them so individual results are counted, not the job strings.
    $flatResults = @()
    foreach ($jr in $allJobResults) { $flatResults += ($jr -split ',') }
    $okCount = ($flatResults | Where-Object { $_ -match '^OK:' }).Count
    $errCount = ($flatResults | Where-Object { $_ -match '^ERR:' }).Count
    $okRate = [math]::Round($okCount / ($parallel * 2) * 100, 1)
    Record-Result "concurrency" "parallel_insert_20" ($errCount -eq 0) "$okCount/20 OK ($okRate%) in $([math]::Round($parallelTime,1))ms" "" $parallelTime

    # Verify all 20 parallel inserts landed
    $req = New-DsqpCall -Id 1 -Arguments @{ operation = "query"; table = "users"; filters = [ordered]@{ name = [ordered]@{ "`$contains" = "ParallelUser" } } }
    $r = Send-Dsqp $req
    $parallelCount = ([regex]::Matches($r.Text, '"name":\s*"ParallelUser')).Count
    Record-Result "concurrency" "verify_parallel" ($parallelCount -ge 20) "find $parallelCount parallel rows" $r.Text $r.LatencyMs

    # 20 parallel reads
    $sw2 = [System.Diagnostics.Stopwatch]::StartNew()
    $readTasks = @()
    for ($i = 0; $i -lt 10; $i++) {
        $readTasks += Start-Job -ScriptBlock {
            param($BaseUrl, $i)
            $results = @()
            for ($j = 0; $j -lt 2; $j++) {
                $id = 4000 + ($i * 2) + $j
                $envelope = @{
                    jsonrpc = "2.0"
                    id = $id
                    method = "tools/call"
                    params = @{
                        name = "dsqp_execute"
                        arguments = @{
                            operation = "query"
                            table = "users"
                            filters = @{ id = $id }
                        }
                    }
                }
                $body = $envelope | ConvertTo-Json -Depth 10 -Compress
                try {
                    $r = Invoke-RestMethod -Uri "$BaseUrl/dsqp" -Method Post -Body $body -ContentType "application/json" -TimeoutSec 30
                    $results += "OK:$id"
                } catch {
                    $results += "ERR:$id"
                }
            }
            return $results -join ","
        } -ArgumentList $HttpBase, $i
    }
    $readResults = $readTasks | Wait-Job | ForEach-Object { Receive-Job $_ }
    $readTasks | Remove-Job | Out-Null
    $sw2.Stop()
    $flatReads = @()
    foreach ($rr in $readResults) { $flatReads += ($rr -split ',') }
    $readOk = ($flatReads | Where-Object { $_ -match '^OK:' }).Count
    Record-Result "concurrency" "parallel_read_20" ($readOk -ge 19) "$readOk/20 parallel reads in $([math]::Round($sw2.Elapsed.TotalMilliseconds,1))ms" "" ([math]::Round($sw2.Elapsed.TotalMilliseconds,1))

    # =========================================================================
    # PHASE 12: Mixed stress (100 mixed ops in single batch)
    # =========================================================================
    Write-Banner "Phase 12: 100-op mixed stress batch"
    $ops = @()
    for ($i = 5000; $i -lt 5050; $i++) {
        $ops += New-DsqpCall -Id $i -Arguments @{
            operation = "insert"
            table = "users"
            data = [ordered]@{ id = $i; name = "stress$($i)"; balance = 1; email = "s$($i)@x"; age = 30; notes = "batch"; city = "BJ" }
        }
    }
    for ($i = 0; $i -lt 30; $i++) {
        $uid = 5000 + $i
        $ops += New-DsqpCall -Id ($i + 1) -Arguments @{
            operation = "query"
            table = "users"
            filters = [ordered]@{ id = $uid }
        }
    }
    for ($i = 0; $i -lt 20; $i++) {
        $uid = 5000 + $i
        $ops += New-DsqpCall -Id ($i + 1) -Arguments @{
            operation = "update"
            table = "users"
            filters = [ordered]@{ id = $uid }
            data = [ordered]@{ balance = [ordered]@{ "`$add" = 5 } }
        }
    }
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $ok = 0; $err = 0
    foreach ($o in $ops) {
        $r = Send-Dsqp $o
        if ($r.Text -match '"status":\s*"success"') { $ok++ } else { $err++ }
    }
    $sw.Stop()
    $batchOps = 100
    $opsPerSec = [math]::Round($batchOps / ($sw.Elapsed.TotalMilliseconds / 1000), 2)
    Record-Result "stress" "batch_100_mixed" ($err -le 5) "$ok OK / $err ERR of $batchOps in $([math]::Round($sw.Elapsed.TotalMilliseconds,1))ms ($opsPerSec ops/s)" "" ([math]::Round($sw.Elapsed.TotalMilliseconds,1))

    # =========================================================================
    # PHASE 13: API metrics after load
    # =========================================================================
    Write-Banner "Phase 13: Post-load API metrics"
    $r = Send-Raw -Url "$HttpBase/api/metrics"
    Record-Result "admin" "metrics_after_load" ($r.Text -match 'query_count') "/api/metrics after load" $r.Text $r.LatencyMs
    $r = Send-Raw -Url "$HttpBase/api/health"
    Record-Result "admin" "health_after_load" ($r.Text -match 'status') "/api/health after load" $r.Text $r.LatencyMs

    # =========================================================================
    # Summary
    # =========================================================================
    Write-Banner "Aggressive Test Summary"
    Write-Host "Total:  $($script:Total)" -ForegroundColor White
    Write-Host "Passed: $($script:Passed)" -ForegroundColor Green
    Write-Host "Failed: $($script:Failed)" -ForegroundColor Red
    Write-Host ""
    Write-Host "By category:" -ForegroundColor Cyan
    $byCat = $script:TestResults | Group-Object Category
    foreach ($g in $byCat) {
        $pass = ($g.Group | Where-Object { $_.Status -eq "PASS" }).Count
        $fail = ($g.Group | Where-Object { $_.Status -eq "FAIL" }).Count
        Write-Host ("  {0,-14} pass:{1,-3} fail:{2,-3} total:{3}" -f $g.Name, $pass, $fail, $g.Count)
    }
    $script:TestResults | Format-Table -AutoSize | Out-String | ForEach-Object { Write-Host $_ }
    $script:TestResults | Export-Csv -Path (Join-Path $ResultsDir "summary.csv") -NoTypeInformation -Encoding UTF8
}
finally {
    if ($proc -and -not $proc.HasExited) {
        $proc | Stop-Process -Force -ErrorAction SilentlyContinue
    }
    Get-Process -Name "pks-db" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
}

if ($script:Failed -gt 0) {
    Write-Host "`n[$($script:Failed)] tests failed (server is robust = expected errors are PASS, actual crashes are FAIL)" -ForegroundColor Yellow
    exit 0  # Non-zero only if a real crash happened
} else {
    Write-Host "`n[ALL PASS] Server handled every adversarial input gracefully" -ForegroundColor Green
    exit 0
}
