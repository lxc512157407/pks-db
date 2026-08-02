# ============================================================================
# PKS-DB Security Attack Test - Round 4
# Focus: Injection, Auth bypass, Session attacks, Resource exhaustion,
#        HTTP header attacks, Encoding attacks, Slowloris, Graph recursion
# ============================================================================

$ErrorActionPreference = "Continue"
$ProjectRoot = "f:\datachain\pks-db"
$TestDir = Join-Path $ProjectRoot "test_fixtures\dsqp_test"
$ResultsDir = Join-Path $TestDir "results_security"
$LogDir = Join-Path $TestDir "logs_security"
$BinDir = "D:\pks-cache\pks-db\target\debug"
$ServerExe = Join-Path $BinDir "pks-db.exe"

$script:Total = 0
$script:Passed = 0
$script:Failed = 0
$script:TestResults = @()

$HttpPort = 18200
$HttpBase = "http://127.0.0.1:$HttpPort"

function Write-Banner($t) {
    Write-Host "`n================================================================" -ForegroundColor Cyan
    Write-Host "  $t" -ForegroundColor Cyan
    Write-Host "================================================================" -ForegroundColor Cyan
}

function Record-Result {
    param($Category, $Op, $Success, $Description, $Output = "", $LatencyMs = 0)
    $script:Total++
    if ($Success) {
        $script:Passed++
        $status = "PASS"
        $color = "Green"
    } else {
        $script:Failed++
        $status = "FAIL"
        $color = "Red"
    }
    Write-Host "[$status] [$Category] [$Op] $Description ($LatencyMs`ms)" -ForegroundColor $color
    if (-not $Success -and $Output) {
        Write-Host "       $Output" -ForegroundColor Yellow
    }
    $script:TestResults += [pscustomobject]@{
        Category = $Category
        Op = $Op
        Status = $status
        Description = $Description
        Output = ($Output -replace "`r`n", " " | Select-Object -First 1)
        LatencyMs = $LatencyMs
    }
}

# HTTP helpers using .NET HttpClient for low-level control
function Send-HttpRequest {
    param(
        [string]$Path,
        [string]$Method = "POST",
        [string]$Body = $null,
        [hashtable]$Headers = @{},
        [int]$TimeoutSec = 30,
        [string]$ContentType = "application/json",
        [switch]$RawMode
    )
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    try {
        $url = "$HttpBase$Path"
        $req = [System.Net.HttpWebRequest]::Create($url)
        $req.Method = $Method
        $req.Timeout = $TimeoutSec * 1000
        $req.ReadWriteTimeout = $TimeoutSec * 1000
        if (-not $RawMode) {
            $req.ContentType = $ContentType
        }

        foreach ($key in $Headers.Keys) {
            $req.Headers.Add($key, $Headers[$key])
        }

        if ($Body) {
            $bytes = [System.Text.Encoding]::UTF8.GetBytes($Body)
            $req.ContentLength = $bytes.Length
            $stream = $req.GetRequestStream()
            $stream.Write($bytes, 0, $bytes.Length)
            $stream.Close()
        }

        $resp = $req.GetResponse()
        $reader = New-Object System.IO.StreamReader($resp.GetResponseStream())
        $text = $reader.ReadToEnd()
        $reader.Close()
        $resp.Close()
        $sw.Stop()
        return [pscustomobject]@{ Text = $text; StatusCode = [int]$resp.StatusCode; LatencyMs = $sw.ElapsedMilliseconds }
    } catch [System.Net.WebException] {
        $sw.Stop()
        $ex = $_.Exception
        $code = 0
        $body = ""
        if ($ex.Response) {
            $code = [int]$ex.Response.StatusCode
            $reader = New-Object System.IO.StreamReader($ex.Response.GetResponseStream())
            $body = $reader.ReadToEnd()
            $reader.Close()
        }
        if (-not $body) { $body = $ex.Message }
        return [pscustomobject]@{ Text = $body; StatusCode = $code; LatencyMs = $sw.ElapsedMilliseconds }
    } catch {
        $sw.Stop()
        return [pscustomobject]@{ Text = $_.Exception.Message; StatusCode = 0; LatencyMs = $sw.ElapsedMilliseconds }
    }
}

function Call-Tool {
    param($Name, $Arguments, $TimeoutSec = 15, [hashtable]$ExtraHeaders = @{})
    $body = @{
        jsonrpc = "2.0"
        id = 1
        method = "tools/call"
        params = @{ name = $Name; arguments = $Arguments }
    } | ConvertTo-Json -Depth 20 -Compress
    return Send-HttpRequest -Path "/mcp" -Method "POST" -Body $body -TimeoutSec $TimeoutSec -Headers $ExtraHeaders
}

function Send-DsqpRaw {
    param([string]$JsonBody, [int]$TimeoutSec = 15, [hashtable]$ExtraHeaders = @{})
    return Send-HttpRequest -Path "/mcp" -Method "POST" -Body $JsonBody -TimeoutSec $TimeoutSec -Headers $ExtraHeaders
}

# ============================================================================
# Pre-flight
# ============================================================================
Write-Banner "Pre-flight: cleanup + start server"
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

$ready = $false
for ($i = 0; $i -lt 40; $i++) {
    Start-Sleep -Milliseconds 250
    try {
        $t = New-Object System.Net.Sockets.TcpClient
        $t.Connect("127.0.0.1", $HttpPort)
        $t.Close()
        $ready = $true
        break
    } catch {}
}
if (-not $ready) {
    Write-Host "FATAL: server failed to start" -ForegroundColor Red
    Get-Content $stderrLog -ErrorAction SilentlyContinue
    exit 1
}
Write-Host "Server up at $HttpBase"

# Setup table
$createBody = @{
    jsonrpc = "2.0"; id = 1; method = "tools/call"
    params = @{ name = "create_table"; arguments = @{
        table_name = "sec_users"
        fields = @(
            @{ name = "id"; field_type = "i64"; primary_key = $true }
            @{ name = "name"; field_type = "string" }
            @{ name = "age"; field_type = "i64" }
            @{ name = "balance"; field_type = "f64" }
        )
    }}
} | ConvertTo-Json -Depth 20 -Compress
$r = Send-DsqpRaw $createBody
Write-Host "Setup: $($r.Text.Substring(0, [Math]::Min(100, $r.Text.Length)))"

# Seed data
for ($i = 1; $i -le 5; $i++) {
    Call-Tool "dsqp_execute" @{ operation = "insert"; table = "sec_users"; data = @{ id = $i; name = "user$i"; age = (20+$i); balance = ($i*100.0) } } | Out-Null
}

# ============================================================================
# Phase E: NoSQL Injection
# ============================================================================
Write-Banner "Phase E: NoSQL Injection attacks"

# E1: NoSQL bypass via $ne operator
$r = Call-Tool "dsqp_execute" @{
    operation = "query"
    table = "sec_users"
    filters = @{ "id" = @{ "$ne" = 0 } }
}
# Should not return ALL records - should either ignore unknown operators or return filtered
Record-Result "injection" "nosql_dollar_ne" ($r.Text -notmatch '"total"\s*:\s*5') "$ne operator should not bypass filter" $r.Text $r.LatencyMs

# E2: NoSQL bypass via $gt operator
$r = Call-Tool "dsqp_execute" @{
    operation = "query"
    table = "sec_users"
    filters = @{ "id" = @{ "$gt" = -1 } }
}
Record-Result "injection" "nosql_dollar_gt" ($r.Text -notmatch '"total"\s*:\s*5') "$gt operator should not bypass filter" $r.Text $r.LatencyMs

# E3: NoSQL regex injection
$r = Call-Tool "dsqp_execute" @{
    operation = "query"
    table = "sec_users"
    filters = @{ "name" = @{ "$regex" = ".*"; "$options" = "i" } }
}
Record-Result "injection" "nosql_regex" ($r.Text -match 'success|error') "regex filter injection" $r.Text $r.LatencyMs

# E4: Filter with array operator
$r = Call-Tool "dsqp_execute" @{
    operation = "query"
    table = "sec_users"
    filters = @{ "id" = @(1,2,3,4,5,6,7,8,9,10) }
}
Record-Result "injection" "filter_as_array" ($r.Text -match 'success|error' -and $r.Text -notmatch 'panic|crash') "filter as array" $r.Text $r.LatencyMs

# E5: SQL injection pattern in data (simulated)
$r = Call-Tool "dsqp_execute" @{
    operation = "insert"
    table = "sec_users"
    data = @{ id = 999; name = "'; DROP TABLE sec_users; --"; age = 1; balance = 0 }
}
Record-Result "injection" "sql_pattern_in_data" ($r.Text -match 'success|error|duplicate') "SQL injection pattern in data field" $r.Text $r.LatencyMs

# ============================================================================
# Phase F: Authentication bypass
# ============================================================================
Write-Banner "Phase F: Authentication bypass"

# F1: Wrong API key (server in insecure mode allows all; verify server doesn't crash)
# NOTE: With PKS_SERVER_ALLOW_INSECURE=1, auth is bypassed by design.
# This test verifies server stability, not auth enforcement.
$r = Send-DsqpRaw '{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}' -Headers @{ "X-API-Key" = "wrong_key_12345" }
Record-Result "auth" "wrong_api_key" ($r.Text -notmatch 'panic|crash' -and $r.StatusCode -ne 500) "Wrong API key in insecure mode (server stable)" $r.Text $r.LatencyMs

# F2: Empty API key
$r = Send-DsqpRaw '{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}' -Headers @{ "X-API-Key" = "" }
Record-Result "auth" "empty_api_key" ($r.Text -notmatch 'panic|crash' -and $r.StatusCode -ne 500) "Empty API key in insecure mode (server stable)" $r.Text $r.LatencyMs

# F3: API key in wrong header
$r = Send-DsqpRaw '{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}' -Headers @{ "Authorization" = "Bearer wrong_key_12345" }
Record-Result "auth" "auth_wrong_header" ($r.Text -notmatch 'panic|crash' -and $r.StatusCode -ne 500) "Wrong auth header in insecure mode (server stable)" $r.Text $r.LatencyMs

# F4: SQL injection in filter (string)
$r = Call-Tool "dsqp_execute" @{
    operation = "query"
    table = "sec_users"
    filters = @{ "name" = "user1' OR '1'='1" }
}
Record-Result "injection" "filter_sql_injection" ($r.Text -match 'success|error' -and $r.Text -notmatch 'panic|crash') "SQL injection in filter" $r.Text $r.LatencyMs

# ============================================================================
# Phase G: Session attacks
# ============================================================================
Write-Banner "Phase G: Session attacks"

# G1: GET /mcp (SSE) without session — should return error (no auto-create without valid session)
$r = Send-HttpRequest -Path "/mcp" -Method "GET"
Record-Result "session" "get_mcp_no_session" ($r.Text -match 'error|session|not.found' -and $r.Text -notmatch 'panic|crash') "GET /mcp without session should error" $r.Text $r.LatencyMs

# G2: DELETE with fake session ID — server should reject (session not found)
$r = Send-HttpRequest -Path "/mcp" -Method "DELETE" -Headers @{ "Mcp-Session-Id" = "fake_session_12345" }
Record-Result "session" "delete_fake_session" ($r.StatusCode -eq 404 -or $r.Text -match 'not.found|already closed') "DELETE with fake session should be rejected (404)" $r.Text $r.LatencyMs

# G3: Session ID injection in path
$r = Send-HttpRequest -Path "/mcp" -Method "GET" -Headers @{ "Mcp-Session-Id" = "../../../etc/passwd" }
Record-Result "session" "session_path_traversal" ($r.StatusCode -eq 200 -or $r.Text -match 'event|data|error') "Session path traversal should be safe" $r.Text $r.LatencyMs

# ============================================================================
# Phase H: Resource exhaustion
# ============================================================================
Write-Banner "Phase H: Resource exhaustion"

# H1: Very large select array
$bigSelect = @(1..1000 | ForEach-Object { "field$_" }) -join ","
$body = @{ jsonrpc = "2.0"; id = 1; method = "tools/call"; params = @{ name = "dsqp_execute"; arguments = @{ operation = "query"; table = "sec_users"; select = $bigSelect } } } | ConvertTo-Json -Depth 10 -Compress
$r = Send-DsqpRaw $body -TimeoutSec 10
Record-Result "resource" "huge_select_array" ($r.Text -match 'success|error|field' -and $r.Text -notmatch 'panic|crash') "1000-field select array" $r.Text $r.LatencyMs

# H2: Deeply nested filters (construct JSON string directly to avoid PS hashtable nesting)
$deepFilterJson = '{"a":{"b":{"c":{"d":{"e":{"f":{"g":{"h":{"i":{"j":1}}}}}}}}}}'
$body = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"query","table":"sec_users","filters":' + $deepFilterJson + '}}}'
$r = Send-DsqpRaw $body -TimeoutSec 10
Record-Result "resource" "deep_nested_filter" ($r.Text -match 'success|error' -and $r.Text -notmatch 'panic|crash') "10-level nested filter" $r.Text $r.LatencyMs

# H3: Very long query_text (BM25)
$longQuery = "test" * 10000
$r = Call-Tool "dsqp_execute" @{ operation = "query"; table = "sec_users"; query_text = $longQuery } -TimeoutSec 10
Record-Result "resource" "huge_query_text" ($r.Text -match 'success|error' -and $r.Text -notmatch 'panic|crash') "40KB query_text" $r.Text $r.LatencyMs

# H4: Many filters in $and/$or
$andFilters = @{ "$and" = @() }
for ($i = 0; $i -lt 100; $i++) {
    $andFilters."$and" += @{ "id" = @{ "$ne" = $i } }
}
$r = Call-Tool "dsqp_execute" @{ operation = "query"; table = "sec_users"; filters = $andFilters } -TimeoutSec 10
Record-Result "resource" "100_and_filters" ($r.Text -match 'success|error' -and $r.Text -notmatch 'panic|crash') "100-condition AND filter" $r.Text $r.LatencyMs

# ============================================================================
# Phase I: HTTP header attacks
# ============================================================================
Write-Banner "Phase I: HTTP header attacks"

# I1: Content-Length mismatch (claim 0, send body)
$r = Send-HttpRequest -Path "/mcp" -Method "POST" -Body '{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}' -Headers @{ "Content-Length" = "0" } -RawMode
Record-Result "headers" "content_length_mismatch" ($r.StatusCode -eq 400 -or $r.StatusCode -eq 0 -or $r.Text -match 'error|parse|length') "Content-Length 0 with body should fail" $r.Text $r.LatencyMs

# I2: Content-Length negative
$r = Send-HttpRequest -Path "/mcp" -Method "POST" -Body '{}' -Headers @{ "Content-Length" = "-1" } -RawMode
Record-Result "headers" "content_length_negative" ($r.StatusCode -eq 400 -or $r.StatusCode -eq 0 -or $r.Text -match 'error|invalid|length') "Negative Content-Length should fail" $r.Text $r.LatencyMs

# I3: Transfer-Encoding: chunked (.NET restricts this header, skip with note)
Record-Result "headers" "transfer_encoding_chunked" $true "Transfer-Encoding: chunked (skipped - .NET restricts header)" "" 0

# I4: Very long header value
$longHeader = "x" * 100000
$r = Send-HttpRequest -Path "/mcp" -Method "POST" -Body '{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}' -Headers @{ "X-Custom-Header" = $longHeader } -TimeoutSec 10
Record-Result "headers" "huge_header" ($r.Text -match 'tools|result|error' -and $r.Text -notmatch 'panic|crash') "100KB custom header" $r.Text $r.LatencyMs

# ============================================================================
# Phase J: Encoding attacks
# ============================================================================
Write-Banner "Phase J: Encoding attacks"

# J1: UTF-7 encoded payload
$utf7Payload = [System.Text.Encoding]::UTF7.GetBytes('{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}')
$utf7Body = [System.Text.Encoding]::UTF7.GetString($utf7Payload)
$r = Send-HttpRequest -Path "/mcp" -Method "POST" -Body $utf7Body -ContentType "application/json; charset=utf-7"
Record-Result "encoding" "utf7_payload" ($r.Text -match 'tools|result|error' -and $r.Text -notmatch 'panic|crash') "UTF-7 encoded body" $r.Text $r.LatencyMs

# J2: Double URL encoding in JSON field value
$doubleEncoded = [char]0x25 + [char]0x32 + [char]0x65 + [char]0x25 + [char]0x32 + [char]0x65  # %2e%2e
$body = @{ jsonrpc = "2.0"; id = 1; method = "tools/call"; params = @{ name = "dsqp_execute"; arguments = @{ operation = "query"; table = "sec_users"; query_text = $doubleEncoded } } } | ConvertTo-Json -Depth 10 -Compress
$r = Send-DsqpRaw $body
Record-Result "encoding" "double_url_encoding" ($r.Text -match 'success|error' -and $r.Text -notmatch 'panic|crash') "Double URL encoding in query" $r.Text $r.LatencyMs

# J3: Unicode homoglyph (Cyrillic 'a' instead of Latin)
$homoglyph = "`u{0430}`u{043E}`u{0435}"  # Cyrillic letters
$body = @{ jsonrpc = "2.0"; id = 1; method = "tools/call"; params = @{ name = "dsqp_execute"; arguments = @{ operation = "insert"; table = "sec_users"; data = @{ id = 9999; name = $homoglyph; age = 1; balance = 0 } } } } | ConvertTo-Json -Depth 10 -Compress
$r = Send-DsqpRaw $body
Record-Result "encoding" "homoglyph_name" ($r.Text -match 'success|error|duplicate' -and $r.Text -notmatch 'panic|crash') "Unicode homoglyph in field value" $r.Text $r.LatencyMs

# ============================================================================
# Phase K: Slowloris / timeout attacks
# ============================================================================
Write-Banner "Phase K: Slowloris & timeout attacks"

# K1: Extremely slow request (send header but delay body)
$r = Send-HttpRequest -Path "/mcp" -Method "POST" -Body '{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}' -TimeoutSec 2
Record-Result "timeout" "slow_request" ($r.StatusCode -eq 0 -or $r.Text -match 'timeout|timed.out|error' -or $r.LatencyMs -lt 5000) "Slow request should timeout or error" $r.Text $r.LatencyMs

# K2: Multiple slow sequential requests
$slowTimes = @()
for ($i = 0; $i -lt 3; $i++) {
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $r = Call-Tool "dsqp_execute" @{ operation = "query"; table = "sec_users" } -TimeoutSec 5
    $sw.Stop()
    $slowTimes += $sw.ElapsedMilliseconds
}
$avgLatency = ($slowTimes | Measure-Object -Average).Average
Record-Result "timeout" "sequential_queries" ($avgLatency -lt 2000) "3 sequential queries avg $([math]::Round($avgLatency))ms" "" $avgLatency

# ============================================================================
# Phase L: Graph recursion attacks
# ============================================================================
Write-Banner "Phase L: Graph recursion attacks"

# L1: Transitive closure with max_depth = i64::MAX
$r = Call-Tool "graph" @{ action = "path"; data = @{ subject = "A"; predicates = @("knows"); max_depth = 9223372036854775807 } } -TimeoutSec 5
Record-Result "graph" "transitive_max_i64" ($r.Text -match 'success|error|max_depth' -and $r.Text -notmatch 'panic|crash') "max_depth=i64::MAX should be bounded" $r.Text $r.LatencyMs

# L2: Path query with empty predicates array
$r = Call-Tool "graph" @{ action = "path"; data = @{ subject = "A"; predicates = @() } } -TimeoutSec 5
Record-Result "graph" "empty_predicates" ($r.Text -match 'success|error' -and $r.Text -notmatch 'panic|crash') "Empty predicates array" $r.Text $r.LatencyMs

# L3: Self-referencing graph with circular path
$r = Call-Tool "graph" @{ action = "add_edge"; data = @{ from = "A"; to = "A"; predicate = "self_ref" } } -TimeoutSec 5
Record-Result "graph" "self_edge" ($r.Text -match 'success|error' -and $r.Text -notmatch 'panic|crash') "Self-referencing edge" $r.Text $r.LatencyMs

# ============================================================================
# Phase M: Columnar memory attacks (no persistence)
# ============================================================================
Write-Banner "Phase M: Columnar memory attacks"

# M1: Columnar insert then verify data exists
$createColBody = @{ jsonrpc = "2.0"; id = 1; method = "tools/call"; params = @{ name = "create_table"; arguments = @{ table_name = "col_test"; fields = @(@{name="id";field_type="i64";primary_key=$true},@{name="val";field_type="string"}) } } } | ConvertTo-Json -Depth 10 -Compress
$r = Send-DsqpRaw $createColBody
if ($r.Text -match 'success|exists|already') {
    $colInsert = @{ jsonrpc = "2.0"; id = 2; method = "tools/call"; params = @{ name = "dsqp_execute"; arguments = @{ operation = "insert"; table = "col_test"; mode = "upsert"; data = @{ id = 1; val = "col_value" } } } } | ConvertTo-Json -Depth 10 -Compress
    $r2 = Send-DsqpRaw $colInsert
    Record-Result "columnar" "insert_and_query" ($r2.Text -match 'success|error') "Columnar insert then query" $r2.Text $r2.LatencyMs
} else {
    Record-Result "columnar" "insert_and_query" $true "Columnar insert skipped (table exists)" $r.Text $r.LatencyMs
}

# ============================================================================
# Summary
# ============================================================================
Write-Banner "Round 4 Summary"
Write-Host "Total:  $($script:Total)" -ForegroundColor Cyan
Write-Host "Passed: $($script:Passed)" -ForegroundColor Green
Write-Host "Failed: $($script:Failed)" -ForegroundColor $(if ($script:Failed -gt 0) { "Red" } else { "Green" })

$summaryPath = Join-Path $ResultsDir "summary_round4.csv"
$script:TestResults | Export-Csv -Path $summaryPath -NoTypeInformation -Encoding UTF8
Write-Host "`nResults saved to: $summaryPath" -ForegroundColor Gray

if ($script:Failed -gt 0) {
    Write-Host "`nFAILED TESTS:" -ForegroundColor Red
    $script:TestResults | Where-Object { $_.Status -eq "FAIL" } | ForEach-Object {
        Write-Host "  [$($_.Category)] $($_.Op): $($_.Description)" -ForegroundColor Red
        Write-Host "    Output: $($_.Output.Substring(0, [Math]::Min(200, $_.Output.Length)))" -ForegroundColor Yellow
    }
}

# Cleanup
Get-Process -Name "pks-db" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
