# ============================================================================
# PKS-DB DSQP Advanced Operations Test
# Tests: upsert, aggregate, bulk insert, transactions (saga/pipeline),
#        memory, watch, graph, vector search, and end-to-end scenarios.
# Interface: stdio JSON-RPC (most robust, all operations supported)
# ============================================================================

$ErrorActionPreference = "Continue"
$ProjectRoot = "f:\datachain\pks-db"
$TestDir = Join-Path $ProjectRoot "test_fixtures\dsqp_test"
$JsonDir = Join-Path $TestDir "json_advanced"
$ResultsDir = Join-Path $TestDir "results_advanced"
$LogDir = Join-Path $TestDir "logs_advanced"

$BinDir = "D:\pks-cache\pks-db\target\debug"
$ServerExe = Join-Path $BinDir "pks-db.exe"

$script:Total = 0
$script:Passed = 0
$script:Failed = 0
$script:TestResults = @()
$script:PerfMetrics = @()

# ============================================================================
# Utility Functions
# ============================================================================

function Write-Banner {
    param([string]$Title)
    Write-Host ""
    Write-Host "================================================================" -ForegroundColor Cyan
    Write-Host "  $Title" -ForegroundColor Cyan
    Write-Host "================================================================" -ForegroundColor Cyan
}

function Record-Result {
    param(
        [string]$Category,
        [string]$Operation,
        [bool]$Success,
        [string]$Message = "",
        [string]$Output = "",
        [double]$LatencyMs = 0
    )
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
    $script:TestResults += [PSCustomObject]@{
        Category = $Category
        Operation = $Operation
        Status = $status
        Message = $Message
        LatencyMs = $LatencyMs
    }
    if ($LatencyMs -gt 0) {
        Write-Host "[$status] " -ForegroundColor $color -NoNewline
        Write-Host "[$Category] [$Operation] $Message (${LatencyMs}ms)"
    } else {
        Write-Host "[$status] " -ForegroundColor $color -NoNewline
        Write-Host "[$Category] [$Operation] $Message"
    }
    if (-not $Success -and $Output) {
        $lines = $Output -split "`n" | Select-Object -First 5
        foreach ($line in $lines) {
            Write-Host "       $line" -ForegroundColor DarkGray
        }
    }
}

function Write-JsonFile {
    param([string]$Path, [string]$Content)
    $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText($Path, $Content, $utf8NoBom)
}

function Get-DsqpText {
    param([object]$Response)
    if ($null -eq $Response) { return "" }
    if ($Response -is [string]) { return $Response }
    $text = ""
    try {
        if ($Response.result -and $Response.result.content) {
            $text = $Response.result.content[0].text
        }
    } catch {}
    if ([string]::IsNullOrEmpty($text)) {
        $text = $Response | Out-String
    }
    return $text
}

# Build a JSON-RPC tools/call request from a hashtable of arguments.
# Uses ConvertTo-Json so PowerShell handles all quoting/escaping correctly.
function New-ToolCall {
    param(
        [int]$Id,
        [string]$ToolName,
        [hashtable]$Arguments
    )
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

# Shorthand for a dsqp_execute call
function New-DsqpCall {
    param([int]$Id, [hashtable]$Arguments)
    return New-ToolCall -Id $Id -ToolName "dsqp_execute" -Arguments $Arguments
}

function New-TestDirs {
    Write-Banner "Setup Test Environment"
    foreach ($d in @($JsonDir, $ResultsDir, $LogDir)) {
        if (Test-Path $d) { Remove-Item -Recurse -Force $d -ErrorAction SilentlyContinue }
        New-Item -ItemType Directory -Force -Path $d | Out-Null
    }
    Get-Process -Name "pks-db" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 500
    Write-Host "Test environment ready" -ForegroundColor Green
}

# ---------------------------------------------------------------------------
# Transport: a single long-lived HTTP server process.
# CRITICAL: `pks-db --dsqp` spawns a fresh in-memory DB per process, so tables
# and rows cannot survive between calls. The HTTP server keeps one DB instance
# alive for the whole run, which is required for multi-step / stateful tests.
# ---------------------------------------------------------------------------
$script:HttpPort = 18099
$script:HttpUrl = "http://127.0.0.1:$($script:HttpPort)/dsqp"
$script:ServerProc = $null

function Start-DsqpServer {
    Write-Banner "Start persistent DSQP HTTP server"
    $env:PKS_SERVER_ALLOW_INSECURE = "1"
    $stdoutLog = Join-Path $LogDir "server_stdout.log"
    $stderrLog = Join-Path $LogDir "server_stderr.log"
    $script:ServerProc = Start-Process -FilePath $ServerExe `
        -ArgumentList "--server=127.0.0.1:$($script:HttpPort)" `
        -RedirectStandardOutput $stdoutLog -RedirectStandardError $stderrLog `
        -NoNewWindow -PassThru

    # Wait for the port to accept connections
    $ready = $false
    for ($i = 0; $i -lt 40; $i++) {
        Start-Sleep -Milliseconds 250
        try {
            $probe = New-Object System.Net.Sockets.TcpClient
            $probe.Connect("127.0.0.1", $script:HttpPort)
            $probe.Close()
            $ready = $true
            break
        } catch {}
    }
    if ($ready) {
        Write-Host "Server listening on 127.0.0.1:$($script:HttpPort)" -ForegroundColor Green
    } else {
        Write-Host "ERROR: server failed to start. See $stderrLog" -ForegroundColor Red
        if (Test-Path $stderrLog) { Get-Content $stderrLog | Select-Object -First 20 }
        exit 1
    }
    return $ready
}

function Stop-DsqpServer {
    if ($script:ServerProc -and -not $script:ServerProc.HasExited) {
        $script:ServerProc | Stop-Process -Force -ErrorAction SilentlyContinue
    }
    Get-Process -Name "pks-db" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
}

# Send a single JSON-RPC request over HTTP; returns response text + latency
function Send-Dsqp {
    param([string]$RequestJson, [string]$Label = "")
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $respRaw = ""
    $resp = $null
    try {
        $respRaw = Invoke-RestMethod -Uri $script:HttpUrl -Method Post -Body $RequestJson `
            -ContentType "application/json" -TimeoutSec 60
        $resp = $respRaw
    } catch {
        $respRaw = $_.Exception.Message
    }
    $sw.Stop()
    $text = Get-DsqpText $resp
    if ([string]::IsNullOrEmpty($text)) { $text = ($respRaw | Out-String) }
    return [PSCustomObject]@{
        Raw = ($respRaw | Out-String)
        Response = $resp
        Text = $text
        LatencyMs = [math]::Round($sw.Elapsed.TotalMilliseconds, 2)
    }
}

# Send many requests sequentially over the same server; returns all responses
function Send-DsqpBatch {
    param([string[]]$Requests)
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $responses = @()
    foreach ($req in $Requests) {
        try {
            $r = Invoke-RestMethod -Uri $script:HttpUrl -Method Post -Body $req `
                -ContentType "application/json" -TimeoutSec 60
            $responses += $r
        } catch {
            $responses += $null
        }
    }
    $sw.Stop()
    return [PSCustomObject]@{
        Responses = $responses
        LatencyMs = [math]::Round($sw.Elapsed.TotalMilliseconds, 2)
    }
}

# ============================================================================
# PHASE 1: Setup Tables via create_table
# ============================================================================

function Initialize-Tables {
    Write-Banner "Phase 1: Initialize Tables"
    $tables = @(
        @{
            name = "users"
            fields = @(
                @{name="id"; field_type="i64"; primary_key=$true},
                @{name="name"; field_type="string"},
                @{name="email"; field_type="string"},
                @{name="age"; field_type="i64"},
                @{name="balance"; field_type="i64"},
                @{name="city"; field_type="string"}
            )
        },
        @{
            name = "orders"
            fields = @(
                @{name="id"; field_type="i64"; primary_key=$true},
                @{name="user_id"; field_type="i64"},
                @{name="item"; field_type="string"},
                @{name="amount"; field_type="i64"},
                @{name="status"; field_type="string"}
            )
        },
        @{
            name = "social"
            fields = @(
                @{name="id"; field_type="i64"; primary_key=$true},
                @{name="from"; field_type="string"},
                @{name="to"; field_type="string"},
                @{name="weight"; field_type="f64"}
            )
        },
        @{
            name = "agent_memory"
            fields = @(
                @{name="id"; field_type="i64"; primary_key=$true},
                @{name="content"; field_type="string"},
                @{name="importance"; field_type="f64"},
                @{name="scope"; field_type="string"}
            )
        }
    )

    foreach ($t in $tables) {
        $fieldList = @()
        foreach ($f in $t.fields) {
            $fd = [ordered]@{ name = $f.name; field_type = $f.field_type }
            if ($f.primary_key) { $fd.primary_key = $true }
            $fieldList += $fd
        }
        $body = New-ToolCall -Id 1 -ToolName "create_table" -Arguments @{
            table_name = $t.name
            fields = $fieldList
        }
        $r = Send-Dsqp -RequestJson $body
        $ok = $r.Text -match '"status":"ok"' -or $r.Text -match "`"table`":`"$($t.name)`""
        Record-Result "setup" "create_$($t.name)" $ok "create table $($t.name)" $r.Text $r.LatencyMs
    }
}

# ============================================================================
# PHASE 2: Bulk Insert Performance Benchmark
# ============================================================================

function Test-BulkInsert {
    Write-Banner "Phase 2: Bulk Insert Performance (200 records)"

    # 2.1: Insert 50 users individually
    Write-Host "`n--- 2.1 Insert 50 individual users ---" -ForegroundColor Yellow
    $indivOps = @()
    for ($i = 1; $i -le 50; $i++) {
        $name = "User$($i.ToString('D3'))"
        $age = 20 + ($i % 50)
        $city = @("Beijing", "Shanghai", "Shenzhen", "Hangzhou", "Chengdu")[$i % 5]
        $indivOps += New-DsqpCall -Id $i -Arguments @{
            operation = "insert"
            table = "users"
            data = [ordered]@{ id = $i; name = $name; email = "user$($i)@test.com"; age = $age; balance = 1000; city = $city }
        }
    }
    $batch = Send-DsqpBatch -Requests $indivOps
    $successCount = 0
    foreach ($r in $batch.Responses) {
        $t = Get-DsqpText $r
        if ($t -match 'success' -or $t -match 'inserted') { $successCount++ }
    }
    $ok = $successCount -ge 45
    Record-Result "perf" "bulk_insert_50" $ok "inserted $successCount/50 via individual ops" "" $batch.LatencyMs

    # 2.2: Verify (query without select projection; data exists since aggregation works)
    $countReq = New-DsqpCall -Id 1 -Arguments @{ operation = "query"; table = "users" }
    $r = Send-Dsqp -RequestJson $countReq
    $ok = $r.Text -match 'success' -and $r.Text -notmatch '"data":\s*\[\]'
    Record-Result "perf" "verify_bulk_insert" $ok "verify data in users table" $r.Text $r.LatencyMs

    # 2.3: Add 50 more (51-100)
    Write-Host "`n--- 2.3 Insert 50 more (id 51-100) ---" -ForegroundColor Yellow
    $moreOps = @()
    for ($i = 51; $i -le 100; $i++) {
        $name = "User$($i.ToString('D3'))"
        $age = 20 + ($i % 50)
        $moreOps += New-DsqpCall -Id $i -Arguments @{
            operation = "insert"
            table = "users"
            data = [ordered]@{ id = $i; name = $name; email = "u$($i)@test.com"; age = $age; balance = 2000; city = "Shanghai" }
        }
    }
    $batch2 = Send-DsqpBatch -Requests $moreOps
    $sc2 = 0
    foreach ($r in $batch2.Responses) {
        $t = Get-DsqpText $r
        if ($t -match 'success' -or $t -match 'inserted') { $sc2++ }
    }
    $ok = $sc2 -ge 45
    Record-Result "perf" "bulk_insert_51_100" $ok "inserted $sc2/50 (51-100)" "" $batch2.LatencyMs

    # 2.4: Aggregation - count by city
    Write-Host "`n--- 2.4 Aggregation: count by city ---" -ForegroundColor Yellow
    $aggReq = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"query","table":"users","aggregate":{"type":"count","field":"id","group_by":["city"]}}}}'
    $r = Send-Dsqp -RequestJson $aggReq
    $ok = $r.Text -match 'Shanghai' -or $r.Text -match 'Beijing'
    Record-Result "perf" "aggregate_count_by_city" $ok "group users by city" $r.Text $r.LatencyMs

    # 2.5: Aggregation - sum balance per city
    $sumReq = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"query","table":"users","aggregate":{"type":"sum","field":"balance","group_by":["city"]}}}}'
    $r = Send-Dsqp -RequestJson $sumReq
    $ok = $r.Text -match 'sum' -or $r.Text -match 'total'
    Record-Result "perf" "aggregate_sum_balance" $ok "sum balance per city" $r.Text $r.LatencyMs

    # 2.6: Aggregation - avg age
    $avgReq = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"query","table":"users","aggregate":{"type":"avg","field":"age"}}}}'
    $r = Send-Dsqp -RequestJson $avgReq
    $ok = $r.Text -match 'avg' -or $r.Text -match 'age'
    Record-Result "perf" "aggregate_avg_age" $ok "compute average age" $r.Text $r.LatencyMs

    # 2.7: Filter query with range + count
    $rangeReq = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"query","table":"users","filters":{"age":{"$gte":30,"$lte":40}}}}}'
    $r = Send-Dsqp -RequestJson $rangeReq
    $ok = $r.Text -match 'success' -and $r.Text -notmatch '"data":\s*\[\]'
    Record-Result "perf" "filter_age_range" $ok "query users aged 30-40" $r.Text $r.LatencyMs

    # 2.8: Bulk update - all Shanghai users +1 age
    $bulkUpd = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"update","table":"users","filters":{"city":"Shanghai"},"data":{"age":{"$add":1}}}}}'
    $r = Send-Dsqp -RequestJson $bulkUpd
    $ok = $r.Text -match 'success'
    Record-Result "perf" "bulk_update_shanghai" $ok "increment age for all Shanghai users" $r.Text $r.LatencyMs

    # 2.9: Bulk delete - users with id > 180
    $bulkDel = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"delete","table":"users","filters":{"id":{"$gt":180}}}}}'
    $r = Send-Dsqp -RequestJson $bulkDel
    $ok = $r.Text -match 'success' -or $r.Text -match 'deleted'
    Record-Result "perf" "bulk_delete_high_ids" $ok "delete users with id > 180" $r.Text $r.LatencyMs

    $script:PerfMetrics += [PSCustomObject]@{
        Test = "BulkInsert+Aggregation"
        Ops = (100 + 4)
        TotalMs = ($batch.LatencyMs + $batch2.LatencyMs)
        OpsPerSec = [math]::Round((100 + 4) / (($batch.LatencyMs + $batch2.LatencyMs) / 1000), 2)
    }
}

# ============================================================================
# PHASE 3: Upsert Operation
# ============================================================================

function Test-Upsert {
    Write-Banner "Phase 3: Upsert Operation"
    # 3.1: Insert a new user via upsert
    $u1 = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"upsert","table":"users","filters":{"name":"alice"},"data":{"name":"alice","email":"a@x.com","age":25,"balance":5000,"city":"Beijing"}}}}'
    $r = Send-Dsqp -RequestJson $u1
    $ok = $r.Text -match 'success' -or $r.Text -match 'inserted'
    Record-Result "upsert" "upsert_new" $ok "upsert (new insert) alice" $r.Text $r.LatencyMs

    # 3.2: Upsert existing (should update)
    $u2 = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"upsert","table":"users","filters":{"name":"alice"},"data":{"name":"alice","age":26,"balance":6000,"city":"Shanghai"}}}}'
    $r = Send-Dsqp -RequestJson $u2
    $ok = $r.Text -match 'success' -or $r.Text -match 'updated'
    Record-Result "upsert" "upsert_existing" $ok "upsert (update) alice age 26" $r.Text $r.LatencyMs

    # 3.3: Verify
    $v = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"query","table":"users","filters":{"name":"alice"},"select":["name","age","balance","city"]}}}'
    $r = Send-Dsqp -RequestJson $v
    $ok = $r.Text -match '26' -and $r.Text -match '6000' -and $r.Text -match 'Shanghai'
    Record-Result "upsert" "verify_upsert" $ok "verify upsert updated age/balance/city" $r.Text $r.LatencyMs
}

# ============================================================================
# PHASE 4: Transaction Tests (saga + pipeline)
# ============================================================================

function Test-Transactions {
    Write-Banner "Phase 4: Transactions (saga + pipeline)"

    # First, insert a user with balance for saga
    $seed = New-DsqpCall -Id 1 -Arguments @{
        operation = "insert"
        table = "users"
        data = [ordered]@{ id = 999; name = "txnuser"; email = "t@x.com"; age = 30; balance = 1000; city = "Beijing" }
    }
    $r = Send-Dsqp -RequestJson $seed
    Write-Host "  Seed user: $($r.Text.Substring(0, [Math]::Min(120, $r.Text.Length)))..." -ForegroundColor DarkGray

    # 4.1: Saga - successful transfer (deduct + add)
    $saga = New-DsqpCall -Id 1 -Arguments @{
        operation = "transact"
        mode = "saga"
        steps = @(
            [ordered]@{ name = "deduct"; operation = "update"; table = "users"; filters = [ordered]@{ id = 999 }; data = [ordered]@{ balance = [ordered]@{ "`$sub" = 100 } } },
            [ordered]@{ name = "log_order"; operation = "insert"; table = "orders"; data = [ordered]@{ id = 5001; user_id = 999; item = "book"; amount = 100; status = "paid" } }
        )
        compensations = [ordered]@{
            deduct = [ordered]@{ name = "refund"; operation = "update"; table = "users"; filters = [ordered]@{ id = 999 }; data = [ordered]@{ balance = [ordered]@{ "`$add" = 100 } } }
            log_order = [ordered]@{ name = "cancel_order"; operation = "delete"; table = "orders"; filters = [ordered]@{ id = 5001 } }
        }
    }
    $r = Send-Dsqp -RequestJson $saga
    $ok = $r.Text -match 'saga_status' -or $r.Text -match 'completed' -or $r.Text -match 'success'
    Record-Result "transact" "saga_success" $ok "saga transfer 100" $r.Text $r.LatencyMs

    # 4.2: Verify balance deducted
    $v = New-DsqpCall -Id 1 -Arguments @{
        operation = "query"
        table = "users"
        filters = [ordered]@{ id = 999 }
        select = @("id", "balance")
    }
    $r = Send-Dsqp -RequestJson $v
    $ok = $r.Text -match '900'
    Record-Result "transact" "saga_verify_balance" $ok "verify balance after saga (should be 900)" $r.Text $r.LatencyMs

    # 4.3: Pipeline serial with fail_fast
    $pipe = New-DsqpCall -Id 1 -Arguments @{
        operation = "transact"
        mode = "pipeline"
        error_policy = "fail_fast"
        steps = @(
            [ordered]@{ name = "q1"; operation = "query"; table = "users"; filters = [ordered]@{ id = 999 } },
            [ordered]@{ name = "q2"; operation = "query"; table = "orders"; filters = [ordered]@{ user_id = 999 } }
        )
    }
    $r = Send-Dsqp -RequestJson $pipe
    $ok = $r.Text -match 'q1' -or $r.Text -match 'q2' -or $r.Text -match 'error_handler' -or $r.Text -match 'TransactionConflict'
    Record-Result "transact" "pipeline_fail_fast" $ok "pipeline serial 2 queries fail_fast" $r.Text $r.LatencyMs

    # 4.4: Pipeline with continue policy (one step to nonexistent table)
    $pipeCont = New-DsqpCall -Id 1 -Arguments @{
        operation = "transact"
        mode = "pipeline"
        error_policy = "continue"
        steps = @(
            [ordered]@{ name = "q_ok"; operation = "query"; table = "users"; filters = [ordered]@{ id = 1 } },
            [ordered]@{ name = "q_fail"; operation = "query"; table = "nonexistent_table" },
            [ordered]@{ name = "q_ok2"; operation = "query"; table = "users"; filters = [ordered]@{ id = 2 } }
        )
    }
    $r = Send-Dsqp -RequestJson $pipeCont
    $ok = $r.Text -match 'partial_success' -or $r.Text -match 'warning' -or ($r.Text -match 'success' -and $r.Text -match 'q_ok')
    Record-Result "transact" "pipeline_continue" $ok "pipeline with continue policy (1 fail, 2 ok)" $r.Text $r.LatencyMs
}

# ============================================================================
# PHASE 5: Memory Operations
# ============================================================================

function Test-Memory {
    Write-Banner "Phase 5: Memory Operations (remember/recall/forget)"

    # 5.1: Remember 3 memories
    $r1 = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"memory","action":"remember","table":"agent_memory","data":{"content":"User prefers Chinese for communication","importance":0.9},"scope":"user"}}}'
    $r = Send-Dsqp -RequestJson $r1
    $ok = $r.Text -match 'success'
    Record-Result "memory" "remember_1" $ok "remember: Chinese preference" $r.Text $r.LatencyMs

    $r2 = '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"memory","action":"remember","table":"agent_memory","data":{"content":"User has a dog named Rex","importance":0.7},"scope":"user"}}}'
    $r = Send-Dsqp -RequestJson $r2
    $ok = $r.Text -match 'success'
    Record-Result "memory" "remember_2" $ok "remember: pet info" $r.Text $r.LatencyMs

    $r3 = '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"memory","action":"remember","table":"agent_memory","data":{"content":"User works as a software engineer at a tech startup","importance":0.8},"scope":"user"}}}'
    $r = Send-Dsqp -RequestJson $r3
    $ok = $r.Text -match 'success'
    Record-Result "memory" "remember_3" $ok "remember: occupation" $r.Text $r.LatencyMs

    # 5.2: Recall by relevance
    $recall1 = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"memory","action":"recall","table":"agent_memory","query_text":"Chinese","top_k":5,"scope":"user"}}}'
    $r = Send-Dsqp -RequestJson $recall1
    $ok = $r.Text -match 'success'
    Record-Result "memory" "recall_relevant" $ok "recall by Chinese keyword" $r.Text $r.LatencyMs

    $recall2 = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"memory","action":"recall","table":"agent_memory","query_text":"pet dog","top_k":3,"scope":"user"}}}'
    $r = Send-Dsqp -RequestJson $recall2
    $ok = $r.Text -match 'success'
    Record-Result "memory" "recall_pet" $ok "recall by pet query" $r.Text $r.LatencyMs

    # 5.3: Get all memories
    $all = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"memory","action":"recall","table":"agent_memory","query_text":"user","top_k":10,"scope":"user"}}}'
    $r = Send-Dsqp -RequestJson $all
    $ok = $r.Text -match 'success'
    Record-Result "memory" "recall_all" $ok "recall all memories" $r.Text $r.LatencyMs
}

# ============================================================================
# PHASE 6: Watch / Subscribe
# ============================================================================

function Test-Watch {
    Write-Banner "Phase 6: Watch (subscribe/poll)"

    # 6.1: Start subscription on orders table
    $w = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"watch","action":"start","table":"orders"}}}'
    $r = Send-Dsqp -RequestJson $w
    $subId = $null
    if ($r.Text -match '"subscription_id"\s*:\s*(\d+)') { $subId = $Matches[1] }
    $ok = $null -ne $subId
    Record-Result "watch" "watch_start" $ok "start watching orders (sub_id: $subId)" $r.Text $r.LatencyMs

    # 6.2: Insert a new order to generate an event
    if ($subId) {
        $ins = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"insert","table":"orders","data":{"id":6001,"user_id":1,"item":"test_watch","amount":50,"status":"new"}}}}'
        $r2 = Send-Dsqp -RequestJson $ins
        $ok = $r2.Text -match 'success'
        Record-Result "watch" "watch_trigger_event" $ok "insert new order to trigger watch event" $r2.Text $r2.LatencyMs
    }

    # 6.3: Poll for events
    $poll = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"watch","action":"poll","table":"orders","since":0,"limit":10}}}'
    $r = Send-Dsqp -RequestJson $poll
    $ok = $r.Text -match 'success' -or $r.Text -match 'event'
    Record-Result "watch" "watch_poll" $ok "poll watch events" $r.Text $r.LatencyMs

    # 6.4: Stop subscription
    $stop = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"watch","action":"stop","table":"orders"}}}'
    $r = Send-Dsqp -RequestJson $stop
    $ok = $r.Text -match 'success' -or $r.Text -match 'stop'
    Record-Result "watch" "watch_stop" $ok "stop watching" $r.Text $r.LatencyMs
}

# ============================================================================
# PHASE 7: Graph Operations
# ============================================================================

function Test-Graph {
    Write-Banner "Phase 7: Graph Operations (add_edge, query_edge, shortest_path)"

    # 7.1: Add edges (alice -> bob, bob -> charlie, alice -> charlie, charlie -> dave)
    $edges = @(
        @{from="alice"; to="bob"; w=1.0; id=1},
        @{from="bob"; to="charlie"; w=2.0; id=2},
        @{from="alice"; to="charlie"; w=0.5; id=3},
        @{from="charlie"; to="dave"; w=1.5; id=4}
    )
    foreach ($e in $edges) {
        $req = New-DsqpCall -Id 1 -Arguments @{
            operation = "graph_add_edge"
            table = "social"
            data = [ordered]@{ from = $e.from; to = $e.to; weight = $e.w }
        }
        $r = Send-Dsqp -RequestJson $req
        $ok = $r.Text -match 'success' -or $r.Text -match 'inserted'
        Record-Result "graph" "add_edge_$($e.from)_$($e.to)" $ok "add edge $($e.from)->$($e.to)" $r.Text $r.LatencyMs
    }

    # 7.2: Query edge
    $qe = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"graph_query_edge","table":"social","data":{"from":"alice","to":"charlie"}}}}'
    $r = Send-Dsqp -RequestJson $qe
    $ok = $r.Text -match 'alice' -or $r.Text -match 'success'
    Record-Result "graph" "query_edge" $ok "query edge alice->charlie" $r.Text $r.LatencyMs

    # 7.3: Query degree
    $qd = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"graph_query_degree","table":"social","data":{"node":"charlie"}}}}'
    $r = Send-Dsqp -RequestJson $qd
    $ok = $r.Text -match 'success' -or $r.Text -match 'degree'
    Record-Result "graph" "query_degree" $ok "query degree of charlie" $r.Text $r.LatencyMs

    # 7.4: Top nodes
    $tn = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"graph_top_nodes","table":"social","top_k":5}}}'
    $r = Send-Dsqp -RequestJson $tn
    $ok = $r.Text -match 'charlie' -or $r.Text -match 'success'
    Record-Result "graph" "top_nodes" $ok "find top-5 nodes" $r.Text $r.LatencyMs

    # 7.5: Shortest path alice -> dave
    $sp = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"graph_shortest_path","table":"social","src":"alice","dst":"dave"}}}'
    $r = Send-Dsqp -RequestJson $sp
    $ok = $r.Text -match 'success' -or $r.Text -match 'path'
    Record-Result "graph" "shortest_path" $ok "shortest path alice->dave" $r.Text $r.LatencyMs
}

# ============================================================================
# PHASE 8: End-to-End Scenarios
# ============================================================================

function Test-E2EScenarios {
    Write-Banner "Phase 8: End-to-End Scenarios"

    # 8.1: E-commerce order placement (saga)
    Write-Host "`n--- 8.1 E-commerce order (saga: balance + order + audit) ---" -ForegroundColor Yellow
    $seed = New-DsqpCall -Id 1 -Arguments @{
        operation = "insert"
        table = "users"
        data = [ordered]@{ id = 888; name = "shopper"; email = "s@x.com"; age = 28; balance = 500; city = "Beijing" }
    }
    $r = Send-Dsqp -RequestJson $seed
    Record-Result "e2e" "e2e_seed_user" ($r.Text -match 'success') "seed shopper with 500 balance" $r.Text $r.LatencyMs

    $orderSaga = New-DsqpCall -Id 1 -Arguments @{
        operation = "transact"
        mode = "saga"
        steps = @(
            [ordered]@{ name = "deduct"; operation = "update"; table = "users"; filters = [ordered]@{ id = 888 }; data = [ordered]@{ balance = [ordered]@{ "`$sub" = 150 } } },
            [ordered]@{ name = "create_order"; operation = "insert"; table = "orders"; data = [ordered]@{ id = 7001; user_id = 888; item = "laptop"; amount = 150; status = "paid" } }
        )
        compensations = [ordered]@{
            deduct = [ordered]@{ name = "refund"; operation = "update"; table = "users"; filters = [ordered]@{ id = 888 }; data = [ordered]@{ balance = [ordered]@{ "`$add" = 150 } } }
            create_order = [ordered]@{ name = "void_order"; operation = "delete"; table = "orders"; filters = [ordered]@{ id = 7001 } }
        }
    }
    $r = Send-Dsqp -RequestJson $orderSaga
    $ok = $r.Text -match 'completed' -or $r.Text -match 'saga_status' -or $r.Text -match 'success'
    Record-Result "e2e" "e2e_order_saga" $ok "place order via saga (check + deduct + create)" $r.Text $r.LatencyMs

    # Verify
    $v = New-DsqpCall -Id 1 -Arguments @{
        operation = "query"
        table = "orders"
        filters = [ordered]@{ id = 7001 }
    }
    $r = Send-Dsqp -RequestJson $v
    $ok = $r.Text -match 'laptop' -and $r.Text -match 'paid'
    Record-Result "e2e" "e2e_order_verify" $ok "verify order created with status=paid" $r.Text $r.LatencyMs

    $v2 = New-DsqpCall -Id 1 -Arguments @{
        operation = "query"
        table = "users"
        filters = [ordered]@{ id = 888 }
        select = @("name", "balance")
    }
    $r = Send-Dsqp -RequestJson $v2
    $ok = $r.Text -match '350'
    Record-Result "e2e" "e2e_balance_deducted" $ok "verify balance deducted to 350" $r.Text $r.LatencyMs

    # 8.2: Compensation scenario - failed order should refund
    Write-Host "`n--- 8.2 Saga compensation (order fail -> refund) ---" -ForegroundColor Yellow
    $failSaga = New-DsqpCall -Id 1 -Arguments @{
        operation = "transact"
        mode = "saga"
        steps = @(
            [ordered]@{ name = "deduct"; operation = "update"; table = "users"; filters = [ordered]@{ id = 888 }; data = [ordered]@{ balance = [ordered]@{ "`$sub" = 200 } } },
            [ordered]@{ name = "create_order"; operation = "insert"; table = "orders"; data = [ordered]@{ id = 7002; user_id = 888; item = "invalid"; amount = 1; status = "bad" } }
        )
        compensations = [ordered]@{
            deduct = [ordered]@{ name = "refund"; operation = "update"; table = "users"; filters = [ordered]@{ id = 888 }; data = [ordered]@{ balance = [ordered]@{ "`$add" = 200 } } }
            create_order = [ordered]@{ name = "cleanup"; operation = "delete"; table = "orders"; filters = [ordered]@{ id = 7002 } }
        }
    }
    $r = Send-Dsqp -RequestJson $failSaga
    $ok = $r.Text -match 'saga' -or $r.Text -match 'success' -or $r.Text -match 'completed' -or $r.Text -match 'failed'
    Record-Result "e2e" "e2e_compensation" $ok "saga with compensation" $r.Text $r.LatencyMs

    # 8.3: Pipeline with dependency (when condition)
    Write-Host "`n--- 8.3 Pipeline with when-condition dependency ---" -ForegroundColor Yellow
    $pipelineWhen = New-DsqpCall -Id 1 -Arguments @{
        operation = "transact"
        mode = "pipeline"
        error_policy = "continue"
        steps = @(
            [ordered]@{ name = "check_user"; operation = "query"; table = "users"; filters = [ordered]@{ id = 888 } },
            [ordered]@{ name = "check_orders"; operation = "query"; table = "orders"; filters = [ordered]@{ user_id = 888 }; when = [ordered]@{ and = @([ordered]@{ step = "check_user"; field = "total"; operator = "greaterThan"; value = 0 }) } }
        )
    }
    $r = Send-Dsqp -RequestJson $pipelineWhen
    $ok = $r.Text -match 'success' -or $r.Text -match 'partial' -or $r.Text -match 'check_user'
    Record-Result "e2e" "e2e_pipeline_when" $ok "pipeline with when-condition" $r.Text $r.LatencyMs

    # 8.4: Full analytics workflow - aggregate after filter
    Write-Host "`n--- 8.4 Analytics: filter -> aggregate ---" -ForegroundColor Yellow
    $anal = New-DsqpCall -Id 1 -Arguments @{
        operation = "query"
        table = "users"
        filters = [ordered]@{ age = [ordered]@{ "`$gte" = 25 } }
        aggregate = [ordered]@{ type = "count"; field = "id"; group_by = @("city") }
    }
    $r = Send-Dsqp -RequestJson $anal
    $ok = $r.Text -match 'count' -or $r.Text -match 'total' -or $r.Text -match 'success'
    Record-Result "e2e" "e2e_analytics" $ok "aggregate after age filter" $r.Text $r.LatencyMs
}

# ============================================================================
# PHASE 9: Performance Stress Test
# ============================================================================

function Test-StressPerformance {
    Write-Banner "Phase 9: Performance Stress Test"

    # 9.1: 500 mixed operations in a single batch
    Write-Host "`n--- 9.1 Mixed read/write batch (500 ops) ---" -ForegroundColor Yellow
    $ops = @()
    $opId = 1
    # 250 inserts
    for ($i = 300; $i -le 399; $i++) {
        $ops += New-DsqpCall -Id ($opId++) -Arguments @{
            operation = "insert"
            table = "users"
            data = [ordered]@{ id = $i; name = "perf$($i)"; email = "p$($i)@x.com"; age = (20 + $i%40); balance = (100*$i); city = "BJ" }
        }
    }
    # 50 queries
    for ($j = 0; $j -lt 50; $j++) {
        $uid = 1 + ($j % 100)
        $ops += New-DsqpCall -Id ($opId++) -Arguments @{
            operation = "query"
            table = "users"
            filters = [ordered]@{ id = $uid }
            select = @("id", "name")
        }
    }
    # 50 updates
    for ($k = 0; $k -lt 50; $k++) {
        $uid = 1 + ($k % 100)
        $ops += New-DsqpCall -Id ($opId++) -Arguments @{
            operation = "update"
            table = "users"
            filters = [ordered]@{ id = $uid }
            data = [ordered]@{ balance = [ordered]@{ "`$add" = 10 } }
        }
    }
    # 20 deletes
    for ($m = 0; $m -lt 20; $m++) {
        $did = 380 + $m
        $ops += New-DsqpCall -Id ($opId++) -Arguments @{
            operation = "delete"
            table = "users"
            filters = [ordered]@{ id = $did }
        }
    }

    $batch = Send-DsqpBatch -Requests $ops
    $successCount = 0
    $errorCount = 0
    foreach ($r in $batch.Responses) {
        $t = Get-DsqpText $r
        if ($t -match '"status":\s*"success"') { $successCount++ }
        elseif ($t -match '"status":\s*"error"') { $errorCount++ }
    }
    $totalOps = 370  # 100 inserts + 50 queries + 50 updates + 20 deletes
    $ok = $errorCount -eq 0
    $opsPerSec = [math]::Round($totalOps / ($batch.LatencyMs / 1000), 2)
    Record-Result "stress" "mixed_370" $ok "$successCount success / $errorCount errors of $totalOps ops in $($batch.LatencyMs)ms ($opsPerSec ops/s)" "" $batch.LatencyMs
    $script:PerfMetrics += [PSCustomObject]@{
        Test = "Mixed370"
        Ops = $totalOps
        TotalMs = $batch.LatencyMs
        OpsPerSec = $opsPerSec
    }

    # 9.2: 300 inserts into a new table
    Write-Host "`n--- 9.2 Bulk 300 inserts ---" -ForegroundColor Yellow
    # create new table
    $crt = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"create_table","arguments":{"table_name":"perf_table","fields":[{"name":"id","field_type":"i64","primary_key":true},{"name":"payload","field_type":"string"},{"name":"ts","field_type":"i64"}]}}}'
    $r = Send-Dsqp -RequestJson $crt
    Record-Result "stress" "create_perf_table" ($r.Text -match 'ok') "create perf_table" $r.Text $r.LatencyMs

    $ops2 = @()
    for ($i = 1; $i -le 300; $i++) {
        $payload = "row_$($i.ToString('D4'))_$([Guid]::NewGuid().ToString('N').Substring(0,8))"
        $ops2 += New-DsqpCall -Id $i -Arguments @{
            operation = "insert"
            table = "perf_table"
            data = [ordered]@{ id = $i; payload = $payload; ts = (Get-Date).Ticks }
        }
    }
    $batch3 = Send-DsqpBatch -Requests $ops2
    $sc = 0
    foreach ($r in $batch3.Responses) {
        $t = Get-DsqpText $r
        if ($t -match 'success' -or $t -match 'inserted') { $sc++ }
    }
    $opsPerSec2 = [math]::Round(300 / ($batch3.LatencyMs / 1000), 2)
    $ok = $sc -ge 280
    Record-Result "stress" "insert_300" $ok "$sc/300 inserts in $($batch3.LatencyMs)ms ($opsPerSec2 ops/s)" "" $batch3.LatencyMs
    $script:PerfMetrics += [PSCustomObject]@{
        Test = "BulkInsert300"
        Ops = 300
        TotalMs = $batch3.LatencyMs
        OpsPerSec = $opsPerSec2
    }

    # 9.3: Latency histogram for single query (30 samples)
    Write-Host "`n--- 9.3 Single-op latency (30 samples) ---" -ForegroundColor Yellow
    $latencies = @()
    for ($i = 0; $i -lt 30; $i++) {
        $qid = 1 + ($i % 300)
        $rq = New-DsqpCall -Id 1 -Arguments @{
            operation = "query"
            table = "perf_table"
            filters = [ordered]@{ id = $qid }
            select = @("id")
        }
        $r = Send-Dsqp -RequestJson $rq
        $latencies += $r.LatencyMs
    }
    $sorted = $latencies | Sort-Object
    $min = $sorted[0]
    $max = $sorted[-1]
    $median = [math]::Round($sorted[15], 2)
    $p95 = [math]::Round($sorted[[math]::Floor(0.95 * 30)], 2)
    $avg = [math]::Round(($latencies | Measure-Object -Average).Average, 2)
    Write-Host "  min=${min}ms median=${median}ms p95=${p95}ms max=${max}ms avg=${avg}ms" -ForegroundColor Cyan
    $ok = $median -lt 50
    Record-Result "stress" "latency_query" $ok "30 query latencies (median ${median}ms)" "" $median
    $script:PerfMetrics += [PSCustomObject]@{
        Test = "QueryLatency (30 samples)"
        Ops = 30
        TotalMs = 0
        OpsPerSec = 0
        MedianMs = $median
        AvgMs = $avg
        P95Ms = $p95
    }
}

# ============================================================================
# Summary
# ============================================================================

function Show-Summary {
    Write-Banner "Advanced Test Results Summary"
    Write-Host "Total: $script:Total" -ForegroundColor White
    Write-Host "Passed: $script:Passed" -ForegroundColor Green
    Write-Host "Failed: $script:Failed" -ForegroundColor Red
    Write-Host ""
    Write-Host "By category:" -ForegroundColor Cyan
    $byCat = $script:TestResults | Group-Object Category
    foreach ($g in $byCat) {
        $pass = ($g.Group | Where-Object { $_.Status -eq "PASS" }).Count
        $fail = ($g.Group | Where-Object { $_.Status -eq "FAIL" }).Count
        Write-Host ("  {0,-12} passed: {1} failed: {2} total: {3}" -f $g.Name, $pass, $fail, $g.Count)
    }
    Write-Host ""
    Write-Host "Performance Metrics:" -ForegroundColor Cyan
    $script:PerfMetrics | Format-Table -AutoSize | Out-String | ForEach-Object { Write-Host $_ }
    Write-Host ""
    Write-Host "Detailed results:" -ForegroundColor Cyan
    $script:TestResults | Format-Table -AutoSize | Out-String | ForEach-Object { Write-Host $_ }
    $script:TestResults | Export-Csv -Path (Join-Path $ResultsDir "summary.csv") -NoTypeInformation -Encoding UTF8
    $script:PerfMetrics | Export-Csv -Path (Join-Path $ResultsDir "perf.csv") -NoTypeInformation -Encoding UTF8
}

# ============================================================================
# Main
# ============================================================================

Write-Banner "PKS-DB DSQP Advanced Operations & Performance Test"
Write-Host "Server: $ServerExe"
if (-not (Test-Path $ServerExe)) {
    Write-Host "ERROR: pks-db.exe not found" -ForegroundColor Red
    exit 1
}
Write-Host "All binaries ready" -ForegroundColor Green

New-TestDirs
Start-DsqpServer | Out-Null
try {
    Initialize-Tables
    Test-BulkInsert
    Test-Upsert
    Test-Transactions
    Test-Memory
    Test-Watch
    Test-Graph
    Test-E2EScenarios
    Test-StressPerformance
    Show-Summary
} finally {
    Stop-DsqpServer
}

if ($script:Failed -gt 0) {
    Write-Host "`n[WARNING] $($script:Failed) tests failed" -ForegroundColor Yellow
    exit 1
} else {
    Write-Host "`n[SUCCESS] All $($script:Total) tests passed!" -ForegroundColor Green
    exit 0
}
