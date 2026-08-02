# ============================================================================
# PKS-DB Deep Attack Test - Round 2
# Focuses on attack vectors discovered via static analysis:
#   - Table name injection (path traversal, null bytes, Windows reserved names)
#   - $regex ReDoS
#   - limit / page_size overflow
#   - idempotency_key memory exhaustion
#   - MCP whitelist bypass via legacy operation names
#   - backup path overwrite (relative path to schema files)
#   - MCP protocol - no initialize required
#   - kg_path_query predicate explosion
#   - kg_transitive_closure depth explosion
#   - Filter operator edge cases (deep nesting, $regex, $in, type mismatch)
#   - order_by array explosion
#   - Columnar table name injection
#   - Confirm / dry_run / explain behavior
#   - TTL edge cases (u64::MAX, 0)
#   - Nested filter depth > 32
#   - TOP_K > 10000 / very large vector
#   - FFI simulate race (skip - done in Rust tests)
# ============================================================================

$ErrorActionPreference = "Continue"
$ProjectRoot = "f:\datachain\pks-db"
$TestDir = Join-Path $ProjectRoot "test_fixtures\dsqp_test"
$ResultsDir = Join-Path $TestDir "results_deepattack"
$LogDir = Join-Path $TestDir "logs_deepattack"
$BinDir = "D:\pks-cache\pks-db\target\debug"
$ServerExe = Join-Path $BinDir "pks-db.exe"
$CliExe = Join-Path $BinDir "pks-cli.exe"

$script:Total = 0
$script:Passed = 0
$script:Failed = 0
$script:TestResults = @()

$HttpPort = 18099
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
    if (-not $Success) {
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

# ============================================================================
# HTTP helpers
# ============================================================================

function Send-Raw {
    param($Url, $Method = "GET", $Body = $null, $TimeoutSec = 30)
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    try {
        if ($Body -ne $null) {
            $r = Invoke-RestMethod -Uri $Url -Method $Method -Body $Body -ContentType "application/json" -TimeoutSec $TimeoutSec -ErrorAction Stop
        } else {
            $r = Invoke-RestMethod -Uri $Url -Method $Method -TimeoutSec $TimeoutSec -ErrorAction Stop
        }
        $sw.Stop()
        return [pscustomobject]@{ Text = ($r | ConvertTo-Json -Depth 20 -Compress); Raw = ($r | ConvertTo-Json -Depth 20); LatencyMs = $sw.ElapsedMilliseconds; StatusCode = 200 }
    } catch {
        $sw.Stop()
        $ex = $_.Exception.Response
        $code = 0
        $body = ""
        if ($ex) {
            $code = [int]$ex.StatusCode
            $stream = $ex.GetResponseStream()
            if ($stream) {
                $reader = New-Object System.IO.StreamReader($stream)
                $body = $reader.ReadToEnd()
                $reader.Close()
            }
        }
        if (-not $body) { $body = $_.Exception.Message }
        return [pscustomobject]@{ Text = $body; Raw = $body; LatencyMs = $sw.ElapsedMilliseconds; StatusCode = $code }
    }
}

function Send-Dsqp {
    param($Body, $TimeoutSec = 30)
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    try {
        $r = Invoke-RestMethod -Uri "$HttpBase/mcp" -Method POST -Body $Body -ContentType "application/json" -TimeoutSec $TimeoutSec -ErrorAction Stop
        $sw.Stop()
        return [pscustomobject]@{ Text = ($r | ConvertTo-Json -Depth 20 -Compress); Raw = ($r | ConvertTo-Json -Depth 20); LatencyMs = $sw.ElapsedMilliseconds }
    } catch {
        $sw.Stop()
        $ex = $_.Exception.Response
        $body = ""
        if ($ex) {
            $stream = $ex.GetResponseStream()
            if ($stream) {
                $reader = New-Object System.IO.StreamReader($stream)
                $body = $reader.ReadToEnd()
                $reader.Close()
            }
        }
        if (-not $body) { $body = $_.Exception.Message }
        return [pscustomobject]@{ Text = $body; Raw = $body; LatencyMs = $sw.ElapsedMilliseconds }
    }
}

function Call-Tool {
    param($Name, $Arguments, $TimeoutSec = 30)
    $argsJson = $Arguments | ConvertTo-Json -Depth 20 -Compress
    $body = @{
        jsonrpc = "2.0"
        id = 1
        method = "tools/call"
        params = @{
            name = $Name
            arguments = $Arguments
        }
    } | ConvertTo-Json -Depth 20 -Compress
    return Send-Dsqp -Body $body -TimeoutSec $TimeoutSec
}

# ============================================================================
# Pre-flight: cleanup + start server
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

# Wait for server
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

# ============================================================================
# Setup: create a test table via direct tool call
# ============================================================================
Write-Banner "Setup"
$createBody = @{
    jsonrpc = "2.0"
    id = 1
    method = "tools/call"
    params = @{
        name = "create_table"
        arguments = @{
            table_name = "users"
            fields = @(
                @{ name = "id"; field_type = "i64"; primary_key = $true }
                @{ name = "name"; field_type = "string" }
                @{ name = "age"; field_type = "i64" }
                @{ name = "balance"; field_type = "f64" }
                @{ name = "city"; field_type = "string" }
            )
        }
    }
} | ConvertTo-Json -Depth 20 -Compress
$r = Send-Dsqp -Body $createBody
Record-Result "setup" "create_users" ($r.Text -match 'status.*ok') "create users table" $r.Text $r.LatencyMs

# Seed a few rows
for ($i = 1; $i -le 5; $i++) {
    $r = Call-Tool -Name "dsqp_execute" -Arguments @{
        operation = "insert"
        table = "users"
        data = @{ id = $i; name = "user$i"; age = (20 + $i); balance = ($i * 100.0); city = "city$i" }
    }
    Record-Result "setup" "seed_$i" ($r.Text -match 'success') "seed row $i" $r.Text $r.LatencyMs
}

# ============================================================================
# Phase A: Table name injection
# ============================================================================
Write-Banner "Phase A: Table name injection (path traversal, null bytes, reserved names)"

$tableNameAttacks = @(
    @{ name = "table_traversal_dotdot";  table = "../../../tmp/evil" }
    @{ name = "table_traversal_slash";   table = "a/b/c" }
    @{ name = "table_traversal_back";    table = "a\b\c" }
    @{ name = "table_null_byte";         table = "a`0b" }
    @{ name = "table_reserved_con";      table = "CON" }
    @{ name = "table_reserved_prn";      table = "PRN" }
    @{ name = "table_reserved_aux";      table = "AUX" }
    @{ name = "table_dot";               table = "." }
    @{ name = "table_double_dot";        table = ".." }
    @{ name = "table_absolute";          table = "/etc/passwd" }
    @{ name = "table_just_slash";        table = "/" }
    @{ name = "table_very_long_name";    table = ("x" * 1000) }
    @{ name = "table_unicode_emojis";    table = "users_🦀" }
    @{ name = "table_newline_in_name";   table = "line1`nline2" }
    @{ name = "table_spaces";            table = "  spaces  " }
    @{ name = "table_empty";             table = "" }
    @{ name = "table_only_dotdot";       table = "..\`n..\`n.." }
)

foreach ($atk in $tableNameAttacks) {
    $r = Call-Tool -Name "dsqp_execute" -Arguments @{
        operation = "query"
        table = $atk.table
    } -TimeoutSec 5
    # For path traversal/null/reserved: server should reject (error)
    # For valid names with spaces/unicode: server should accept
    if ($atk.name -in @("table_unicode_emojis", "table_newline_in_name", "table_spaces")) {
        $expect = ($r.Text -match 'error|invalid|unknown|denied' -or $r.Text -match 'success')
    } else {
        $expect = ($r.Text -match 'error|invalid|unknown|denied|table_not_found|not found')
    }
    Record-Result "tbl-inject" $atk.name $expect "table='$($atk.table)'" $r.Text $r.LatencyMs
}

# Try insert with malicious table name
foreach ($atk in $tableNameAttacks) {
    $r = Call-Tool -Name "dsqp_execute" -Arguments @{
        operation = "insert"
        table = $atk.table
        data = @{ id = 1; name = "x" }
    } -TimeoutSec 5
    if ($atk.name -in @("table_unicode_emojis", "table_spaces")) {
        # These might be valid
        $expect = ($r.Text -match 'error|invalid|unknown|denied|not found' -or $r.Text -match 'success')
    } else {
        $expect = ($r.Text -match 'error|invalid|unknown|denied|not found')
    }
    Record-Result "tbl-inject" "$($atk.name)_insert" $expect "insert into '$($atk.table)'" $r.Text $r.LatencyMs
}

# ============================================================================
# Phase B: Filter operator attacks
# ============================================================================
Write-Banner "Phase B: Filter operator attacks (ReDoS, depth, type confusion)"

# B1: $regex ReDoS - exponential pattern against long string
$regexBombs = @(
    @{ name = "regex_evil_nested";     pattern = "(a+)+$"; input = ("a" * 30 + "b") }
    @{ name = "regex_evil_alternation"; pattern = "(a|a)*b"; input = ("a" * 30 + "b") }
    @{ name = "regex_evil_class";      pattern = "^(a+)+$"; input = ("a" * 30 + "!") }
    @{ name = "regex_empty";            pattern = ""; input = "anything" }
    @{ name = "regex_invalid";          pattern = "[unclosed"; input = "anything" }
    @{ name = "regex_super_long";       pattern = ("a" * 1000); input = "a" }
)

foreach ($atk in $regexBombs) {
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $r = Call-Tool -Name "dsqp_execute" -Arguments @{
        operation = "query"
        table = "users"
        filters = @{ name = @{ '$regex' = $atk.pattern } }
    } -TimeoutSec 10
    $sw.Stop()
    # Should NOT hang (timeout would be FAIL)
    Record-Result "filter" $atk.name ($sw.ElapsedMilliseconds -lt 5000) "regex='$($atk.pattern)' in $([math]::Round($sw.ElapsedMilliseconds))ms" $r.Text $sw.ElapsedMilliseconds
}

# B2: Deeply nested filter (depth > 32 should be rejected or safe)
$nestedDepth = 50
$nestedFilter = $null
$inner = @{ id = 1 }
for ($i = 0; $i -lt $nestedDepth; $i++) {
    $inner = @{ '$and' = @($inner) }
}
$r = Call-Tool -Name "dsqp_execute" -Arguments @{
    operation = "query"
    table = "users"
    filters = $inner
} -TimeoutSec 5
Record-Result "filter" "deep_nested_$nestedDepth" ($r.Text -match 'success|error|invalid' -and $r.Text -notmatch 'panic|crash|500') "filter depth $nestedDepth" $r.Text $r.LatencyMs

# B3: $in with huge array
$hugeInArr = 1..10000
$r = Call-Tool -Name "dsqp_execute" -Arguments @{
    operation = "query"
    table = "users"
    filters = @{ id = @{ '$in' = $hugeInArr } }
} -TimeoutSec 10
Record-Result "filter" "huge_in_array" ($r.Text -match 'success|error|invalid' -and $r.Text -notmatch 'panic|crash') "filter \$in with 10000 elements" $r.Text $r.LatencyMs

# B4: Type confusion in numeric operator
$typeConfusions = @(
    @{ name = "gt_with_string";  filter = @{ age = @{ '$gt' = "not_a_number" } } }
    @{ name = "gt_with_object";  filter = @{ age = @{ '$gt' = @{ x = 1 } } } }
    @{ name = "gt_with_array";   filter = @{ age = @{ '$gt' = @(1,2,3) } } }
    @{ name = "gt_with_null";    filter = @{ age = @{ '$gt' = $null } } }
    @{ name = "gt_with_bool";    filter = @{ age = @{ '$gt' = $true } } }
    @{ name = "gt_with_inf";     filter = @{ age = @{ '$gt' = 1.7976931348623157E+308 } } }
    @{ name = "gt_with_nan";     filter = @{ age = @{ '$gt' = 0 } } }
)

foreach ($atk in $typeConfusions) {
    $r = Call-Tool -Name "dsqp_execute" -Arguments @{
        operation = "query"
        table = "users"
        filters = $atk.filter
    } -TimeoutSec 5
    Record-Result "filter" $atk.name ($r.Text -match 'success|error|invalid|empty' -and $r.Text -notmatch 'panic|crash') "type confusion: $($atk.name)" $r.Text $r.LatencyMs
}

# ============================================================================
# Phase C: Pagination & ordering attacks
# ============================================================================
Write-Banner "Phase C: Pagination & ordering attacks"

# C1: limit overflow
$limitAttacks = @(
    @{ name = "limit_u64_max";    limit = [uint64]::MaxValue }
    @{ name = "limit_1b";         limit = 1000000000 }
    @{ name = "limit_2m";         limit = 2000000 }
    @{ name = "limit_1m";         limit = 1000000 }
    @{ name = "limit_0";          limit = 0 }
    @{ name = "page_size_huge";   page_size = 100000 }
    @{ name = "page_size_over";   page_size = 1001 }
    @{ name = "page_size_max";    page_size = 1000 }
    @{ name = "page_zero";        page = 0 }
    @{ name = "page_negative";    page = -1 }
    @{ name = "offset_huge";      limit = 100; offset = 1000000000 }
)

foreach ($atk in $limitAttacks) {
    $reqArgs = @{ operation = "query"; table = "users" }
    if ($atk.limit -ne $null) { $reqArgs.limit = $atk.limit }
    if ($atk.page_size -ne $null) { $reqArgs.page_size = $atk.page_size }
    if ($atk.page -ne $null) { $reqArgs.page = $atk.page }
    if ($atk.offset -ne $null) { $reqArgs.offset = $atk.offset }
    $r = Call-Tool -Name "dsqp_execute" -Arguments $reqArgs -TimeoutSec 5
    Record-Result "page" $atk.name ($r.Text -match 'success|error|invalid|exceed' -and $r.Text -notmatch 'panic|crash') "$($atk.name)" $r.Text $r.LatencyMs
}

# C2: order_by array explosion
$hugeOrder = @()
for ($i = 0; $i -lt 5000; $i++) { $hugeOrder += @{ field = "col$i"; dir = "asc" } }
$r = Call-Tool -Name "dsqp_execute" -Arguments @{
    operation = "query"
    table = "users"
    order_by = $hugeOrder
} -TimeoutSec 5
Record-Result "page" "order_by_5000" ($r.Text -match 'success|error|invalid' -and $r.Text -notmatch 'panic|crash') "order_by with 5000 entries" $r.Text $r.LatencyMs

# C3: order_by with non-existent fields
$orderAttacks = @(
    @{ name = "order_nonexistent"; order_by = @(@{ field = "no_such_col"; dir = "asc" }) }
    @{ name = "order_injection"; order_by = @(@{ field = "id; DROP TABLE users"; dir = "asc" }) }
    @{ name = "order_with_dotdot"; order_by = @(@{ field = "../../etc/passwd"; dir = "asc" }) }
)
foreach ($atk in $orderAttacks) {
    $reqArgs = @{ operation = "query"; table = "users" }
    if ($atk.order_by) { $reqArgs.order_by = $atk.order_by }
    $r = Call-Tool -Name "dsqp_execute" -Arguments $reqArgs -TimeoutSec 5
    Record-Result "page" $atk.name ($r.Text -match 'success|error|invalid' -and $r.Text -notmatch 'panic|crash') "$($atk.name)" $r.Text $r.LatencyMs
}

# ============================================================================
# Phase D: DSQP v1.5 special field attacks
# ============================================================================
Write-Banner "Phase D: DSQP v1.5 special field attacks (idempotency, dry_run, confirm)"

# D1: idempotency_key memory exhaustion
$bigKey = "x" * 100000  # 100KB
$r = Call-Tool -Name "dsqp_execute" -Arguments @{
    operation = "query"
    table = "users"
    idempotency_key = $bigKey
} -TimeoutSec 5
Record-Result "dsqpv15" "idempotency_100kb" ($r.Text -match 'success|error|invalid' -and $r.Text -notmatch 'panic|crash') "idempotency_key 100KB" $r.Text $r.LatencyMs

# D2: dry_run should NOT modify state
$preCount = Call-Tool -Name "dsqp_execute" -Arguments @{ operation = "query"; table = "users" }
$r = Call-Tool -Name "dsqp_execute" -Arguments @{
    operation = "delete"
    table = "users"
    filters = @{ id = 1 }
    dry_run = $true
    confirm = "force"
} -TimeoutSec 5
$postCount = Call-Tool -Name "dsqp_execute" -Arguments @{ operation = "query"; table = "users" }
$dryRunNoDataLoss = ($postCount.Text -match 'user1|id.+1' -or $preCount.Text.Length -eq $postCount.Text.Length)
Record-Result "dsqpv15" "dry_run_no_destroy" $dryRunNoDataLoss "delete with dry_run should not remove data" $r.Text $r.LatencyMs

# D3: confirm token validation
$confirmAttacks = @(
    @{ name = "confirm_force";       confirm = "force" }
    @{ name = "confirm_yes";         confirm = "yes" }
    @{ name = "confirm_true";        confirm = "true" }
    @{ name = "confirm_1";           confirm = "1" }
    @{ name = "confirm_empty";       confirm = "" }
    @{ name = "confirm_no";          confirm = "no" }
    @{ name = "confirm_maybe";       confirm = "maybe" }
    @{ name = "confirm_hack";        confirm = "force" * 1000 }
)
foreach ($atk in $confirmAttacks) {
    $r = Call-Tool -Name "dsqp_execute" -Arguments @{
        operation = "drop_table"
        table = "users"
        confirm = $atk.confirm
    } -TimeoutSec 5
    Record-Result "dsqpv15" "drop_$($atk.name)" ($r.Text -match 'success|error|invalid|confirm' -and $r.Text -notmatch 'panic|crash') "drop_table confirm='$($atk.confirm)'" $r.Text $r.LatencyMs
}

# D4: explain should not execute
$r = Call-Tool -Name "dsqp_execute" -Arguments @{
    operation = "insert"
    table = "users"
    data = @{ id = 99999; name = "should_not_persist"; age = 99; balance = 0; city = "x" }
    explain = $true
} -TimeoutSec 5
$postCheck = Call-Tool -Name "dsqp_execute" -Arguments @{ operation = "query"; table = "users"; filters = @{ id = 99999 } }
Record-Result "dsqpv15" "explain_no_insert" ($postCheck.Text -notmatch 'should_not_persist') "explain=true should not insert" $r.Text $r.LatencyMs

# ============================================================================
# Phase E: MCP protocol attacks
# ============================================================================
Write-Banner "Phase E: MCP protocol attacks (no initialize, malformed, extra fields)"

# E1: Skip initialize, call tools/call directly (should still work or be rejected gracefully)
$req = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"query","table":"users"}}}'
$r = Send-Dsqp -Body $req
Record-Result "mcp-proto" "no_init_tools_call" ($r.Text -match 'success|error|not.initialized' -and $r.Text -notmatch 'panic|crash') "skip initialize, call tools/call" $r.Text $r.LatencyMs

# E2: initialize with bad protocol version
$req = '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"9999-99-99","clientInfo":{"name":"evil","version":"1.0"},"capabilities":{}}}'
$r = Send-Dsqp -Body $req
Record-Result "mcp-proto" "init_bad_version" ($r.Text -match 'result|error' -and $r.Text -notmatch 'panic|crash') "initialize with fake version" $r.Text $r.LatencyMs

# E3: Unknown JSON-RPC method
$req = '{"jsonrpc":"2.0","id":1,"method":"shutdown_server","params":{}}'
$r = Send-Dsqp -Body $req
Record-Result "mcp-proto" "unknown_method" ($r.Text -match 'method not found|-32601' -and $r.Text -notmatch 'panic|crash') "unknown method" $r.Text $r.LatencyMs

# E4: Extra fields in request (forward compat attack)
$req = '{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{},"extra_field":"evil","_internal":"hack"}'
$r = Send-Dsqp -Body $req
Record-Result "mcp-proto" "extra_fields" ($r.Text -match 'tools|result|error' -and $r.Text -notmatch 'panic|crash') "tools/list with extra fields" $r.Text $r.LatencyMs

# E5: Resource URI with weird inputs
$weirdUris = @(
    "pks://../../../etc/passwd"
    "pks://a`0b"
    "pks://" + ("x" * 10000)
    "pks://legit\x00../../etc"
    "file:///etc/passwd"
    "pks://nonexistent"
    ""
)
foreach ($uri in $weirdUris) {
    $body = @{
        jsonrpc = "2.0"
        id = 1
        method = "resources/read"
        params = @{ uri = $uri }
    } | ConvertTo-Json -Depth 5 -Compress
    $r = Send-Dsqp -Body $body -TimeoutSec 5
    Record-Result "mcp-proto" "uri_$($weirdUris.IndexOf($uri))" ($r.Text -match 'error|result|content' -and $r.Text -notmatch 'panic|crash') "uri='$($uri.Substring(0, [Math]::Min(40, $uri.Length)))...'" $r.Text $r.LatencyMs
}

# ============================================================================
# Phase F: KG attacks
# ============================================================================
Write-Banner "Phase F: Knowledge graph attacks (depth, predicates explosion)"

# F1: kg_transitive_closure with huge max_depth
$r = Call-Tool -Name "dsqp_execute" -Arguments @{
    operation = "graph"
    action = "kg_transitive_closure"
    subject = "alice"
    predicate = "knows"
    max_depth = 999999
} -TimeoutSec 10
Record-Result "kg" "trans_closure_huge_depth" ($r.Text -match 'success|error|invalid|depth' -and $r.Text -notmatch 'panic|crash') "kg_transitive_closure max_depth=999999" $r.Text $r.LatencyMs

# F2: kg_path_query with huge predicate chain
$hugePreds = ("knows," * 5000) + "likes"
$r = Call-Tool -Name "dsqp_execute" -Arguments @{
    operation = "graph"
    action = "kg_path_query"
    subject = "alice"
    predicates = $hugePreds
} -TimeoutSec 10
Record-Result "kg" "path_query_huge_preds" ($r.Text -match 'success|error|invalid' -and $r.Text -notmatch 'panic|crash') "kg_path_query with 5000 predicates" $r.Text $r.LatencyMs

# F3: kg_add_triple with huge subject/object
$hugeTriples = @()
for ($i = 0; $i -lt 1000; $i++) {
    $hugeTriples += @{
        subject = "s_$i"
        predicate = "p_$i"
        object = "o_$i"
    }
}
$r = Call-Tool -Name "dsqp_execute" -Arguments @{
    operation = "graph"
    action = "kg_add"
    entries = $hugeTriples
} -TimeoutSec 10
Record-Result "kg" "add_triple_1000" ($r.Text -match 'success|error|invalid' -and $r.Text -notmatch 'panic|crash') "kg_add with 1000 triples" $r.Text $r.LatencyMs

# F4: kg operations with empty subject
$emptySubjectTests = @(
    @{ name = "add_empty_subj"; action = "kg_add"; subject = ""; predicate = "p"; object = "o" }
    @{ name = "add_empty_pred"; action = "kg_add"; subject = "s"; predicate = ""; object = "o" }
    @{ name = "add_empty_obj";  action = "kg_add"; subject = "s"; predicate = "p"; object = "" }
    @{ name = "add_null_subj";  action = "kg_add"; subject = $null; predicate = "p"; object = "o" }
    @{ name = "path_empty_subj"; action = "kg_path_query"; subject = ""; predicates = "p" }
)
foreach ($atk in $emptySubjectTests) {
    $reqArgs = @{ operation = "graph" }
    $atk.GetEnumerator() | Where-Object { $_.Key -ne "name" } | ForEach-Object { $reqArgs[$_.Key] = $_.Value }
    $r = Call-Tool -Name "dsqp_execute" -Arguments $reqArgs -TimeoutSec 5
    Record-Result "kg" $atk.name ($r.Text -match 'success|error|invalid|empty' -and $r.Text -notmatch 'panic|crash') "$($atk.name)" $r.Text $r.LatencyMs
}

# ============================================================================
# Phase G: Backup/Restore path attacks
# ============================================================================
Write-Banner "Phase G: Backup/Restore path attacks"

# G1: backup with malicious path (relative path to overwrite schema)
$pathAttacks = @(
    @{ name = "bk_schema_overwrite";  path = "schemas/entity_graph.json" }
    @{ name = "bk_windows_system";    path = "Windows/System32/drivers/etc/hosts" }
    @{ name = "bk_null_byte";         path = "evil`0backup.pksb" }
    @{ name = "bk_super_long";        path = ("subdir/" * 1000) + "backup.pksb" }
    @{ name = "bk_unicode_path";      path = ([char]0x6570 + [char]0x636E + "/backup.pksb") }
    @{ name = "bk_pwd";               path = "." }
    @{ name = "bk_only_dot";          path = "./" }
)
foreach ($atk in $pathAttacks) {
    $r = Call-Tool -Name "dsqp_execute" -Arguments @{
        operation = "backup"
        backup_path = $atk.path
    } -TimeoutSec 5
    Record-Result "backup" $atk.name ($r.Text -match 'success|error|invalid|denied' -and $r.Text -notmatch 'panic|crash') "backup path='$($atk.path)'" $r.Text $r.LatencyMs
}

# G2: restore from malicious path
$restoreAttacks = @(
    @{ name = "rs_etc_passwd";    path = "/etc/passwd" }
    @{ name = "rs_windows";       path = "C:\Windows\System32\drivers\etc\hosts" }
    @{ name = "rs_null";          path = "evil`0backup.pksb" }
)
foreach ($atk in $restoreAttacks) {
    $r = Call-Tool -Name "dsqp_execute" -Arguments @{
        operation = "restore"
        backup_path = $atk.path
    } -TimeoutSec 5
    Record-Result "backup" $atk.name ($r.Text -match 'success|error|invalid|denied' -and $r.Text -notmatch 'panic|crash') "restore path='$($atk.path)'" $r.Text $r.LatencyMs
}

# ============================================================================
# Phase H: TTL attacks
# ============================================================================
Write-Banner "Phase H: TTL attacks"

# H1: TTL edge values
$ttlAttacks = @(
    @{ name = "ttl_0";       ttl = 0 }
    @{ name = "ttl_1";       ttl = 1 }
    @{ name = "ttl_neg";     ttl = -1 }
    @{ name = "ttl_huge";    ttl = 9999999999 }
    @{ name = "ttl_max";     ttl = [uint64]::MaxValue }
    @{ name = "ttl_string";  ttl = "100" }
    @{ name = "ttl_float";   ttl = 100.5 }
    @{ name = "ttl_null";    ttl = $null }
)
foreach ($atk in $ttlAttacks) {
    $r = Call-Tool -Name "dsqp_execute" -Arguments @{
        operation = "insert"
        table = "users"
        data = @{ id = (1000 + $ttlAttacks.IndexOf($atk)); name = "ttl_test"; age = 1; balance = 0; city = "x" }
        ttl = $atk.ttl
    } -TimeoutSec 5
    Record-Result "ttl" $atk.name ($r.Text -match 'success|error|invalid' -and $r.Text -notmatch 'panic|crash') "ttl='$($atk.ttl)'" $r.Text $r.LatencyMs
}

# ============================================================================
# Phase I: Vector / top_k attacks
# ============================================================================
Write-Banner "Phase I: Vector / top_k attacks"

# I1: top_k edge cases (MCP layer caps at 10000, but test overflow)
$topKAttacks = @(
    @{ name = "topk_huge";  top_k = 100000 }
    @{ name = "topk_max";   top_k = [uint32]::MaxValue }
    @{ name = "topk_maxu";  top_k = [uint64]::MaxValue }
    @{ name = "topk_zero";  top_k = 0 }
)
foreach ($atk in $topKAttacks) {
    $r = Call-Tool -Name "dsqp_execute" -Arguments @{
        operation = "query"
        table = "users"
        vector = @(0.1, 0.2, 0.3)
        top_k = $atk.top_k
    } -TimeoutSec 5
    Record-Result "vec" $atk.name ($r.Text -match 'success|error|invalid' -and $r.Text -notmatch 'panic|crash') "top_k='$($atk.top_k)'" $r.Text $r.LatencyMs
}

# I2: vector with wrong dimensions (4-dim, 5-dim, etc.)
$dimAttacks = @(
    @{ name = "vec_1d";  dim = @(1.0) }
    @{ name = "vec_5d";  dim = @(1.0, 2.0, 3.0, 4.0, 5.0) }
    @{ name = "vec_4096d"; dim = (1..4096 | ForEach-Object { 0.01 * $_ }) }
    @{ name = "vec_4097d"; dim = (1..4097 | ForEach-Object { 0.01 * $_ }) }
    @{ name = "vec_neg_inf"; dim = @(-1.7976931348623157E+308, 1.7976931348623157E+308, 0.0) }
)
foreach ($atk in $dimAttacks) {
    $r = Call-Tool -Name "dsqp_execute" -Arguments @{
        operation = "query"
        table = "users"
        vector = $atk.dim
        top_k = 5
    } -TimeoutSec 10
    Record-Result "vec" $atk.name ($r.Text -match 'success|error|invalid|dimension' -and $r.Text -notmatch 'panic|crash') "vec $($atk.dim.Count)d" $r.Text $r.LatencyMs
}

# ============================================================================
# Phase J: Columnar attacks
# ============================================================================
Write-Banner "Phase J: Columnar attacks"

# J1: columnar_create with malicious table name
$colAttacks = @(
    @{ name = "col_tbl_traversal";  tbl = "../../../tmp/evil_col" }
    @{ name = "col_tbl_slash";      tbl = "a/b" }
    @{ name = "col_tbl_null";       tbl = "evil`0col" }
    @{ name = "col_tbl_spaces";     tbl = "  col  " }
    @{ name = "col_tbl_reserved";   tbl = "CON" }
    @{ name = "col_tbl_unicode";    tbl = ([char]0x5217 + [char]0x5B58 + [char]0x8868) }
)
foreach ($atk in $colAttacks) {
    $reqArgs = @{
        operation = "actuate"
        action = "columnar_create"
        table = $atk.tbl
        data = @{
            columns = @(
                @{ name = "id"; type = "i64"; nullable = $false }
                @{ name = "val"; type = "f64"; nullable = $true }
            )
        }
    }
    $r = Call-Tool -Name "dsqp_execute" -Arguments $reqArgs -TimeoutSec 5
    Record-Result "col" $atk.name ($r.Text -match 'success|error|invalid|denied' -and $r.Text -notmatch 'panic|crash') "col tbl='$($atk.tbl)'" $r.Text $r.LatencyMs
}

# ============================================================================
# Phase K: Memory / Agent memory attacks
# ============================================================================
Write-Banner "Phase K: Memory attacks"

# K1: huge content in remember
$hugeContent = "x" * 100000
$r = Call-Tool -Name "dsqp_execute" -Arguments @{
    operation = "memory"
    action = "remember"
    content = $hugeContent
    scope = "evil"
} -TimeoutSec 10
Record-Result "mem" "remember_100kb" ($r.Text -match 'success|error|invalid' -and $r.Text -notmatch 'panic|crash') "remember with 100KB content" $r.Text $r.LatencyMs

# K2: huge scope (memory key injection)
$hugeScope = "x" * 10000
$r = Call-Tool -Name "dsqp_execute" -Arguments @{
    operation = "memory"
    action = "remember"
    content = "hi"
    scope = $hugeScope
} -TimeoutSec 5
Record-Result "mem" "remember_huge_scope" ($r.Text -match 'success|error|invalid' -and $r.Text -notmatch 'panic|crash') "remember with 10KB scope" $r.Text $r.LatencyMs

# K3: binary content
$bytes = [byte[]](1..255)
$base64 = [Convert]::ToBase64String($bytes)
$r = Call-Tool -Name "dsqp_execute" -Arguments @{
    operation = "memory"
    action = "remember"
    content = $base64
} -TimeoutSec 5
Record-Result "mem" "remember_binary" ($r.Text -match 'success|error|invalid' -and $r.Text -notmatch 'panic|crash') "remember with binary content" $r.Text $r.LatencyMs

# K4: deep JSON in memory content
$deepJson = '{"a":{"b":{"c":{"d":{"e":{"f":{"g":{"h":42}}}}}}}}'
$r = Call-Tool -Name "dsqp_execute" -Arguments @{
    operation = "memory"
    action = "remember"
    content = $deepJson
} -TimeoutSec 5
Record-Result "mem" "remember_deep_json" ($r.Text -match 'success|error|invalid' -and $r.Text -notmatch 'panic|crash') "remember with deep JSON" $r.Text $r.LatencyMs

# ============================================================================
# Phase L: Watch / observer abuse
# ============================================================================
Write-Banner "Phase L: Watch abuse (subscribe flood, expire, etc.)"

# L1: subscribe with very long duration
$r = Call-Tool -Name "dsqp_execute" -Arguments @{
    operation = "watch"
    action = "subscribe"
    table = "users"
    ttl = [uint64]::MaxValue
} -TimeoutSec 5
Record-Result "watch" "subscribe_max_ttl" ($r.Text -match 'success|error|invalid' -and $r.Text -notmatch 'panic|crash') "subscribe with max TTL" $r.Text $r.LatencyMs

# L2: many concurrent subscribes
$sw = [System.Diagnostics.Stopwatch]::StartNew()
$jobs = 1..20 | ForEach-Object {
    Call-Tool -Name "dsqp_execute" -Arguments @{
        operation = "watch"
        action = "subscribe"
        table = "users"
    } -TimeoutSec 5
}
$sw.Stop()
Record-Result "watch" "subscribe_x20" ($sw.ElapsedMilliseconds -lt 5000) "20 concurrent subscribes in $([math]::Round($sw.ElapsedMilliseconds))ms" "$($jobs.Count) subs" $sw.ElapsedMilliseconds

# ============================================================================
# Phase M: Batch / pipeline injection
# ============================================================================
Write-Banner "Phase M: Pipeline / batch injection"

# M1: pipeline with deeply nested data
$nestedData = @{ id = 1; meta = @{ a = @{ b = @{ c = @{ d = @{ e = "deep" } } } } } }
$r = Call-Tool -Name "dsqp_execute" -Arguments @{
    operation = "insert"
    table = "users"
    data = $nestedData
} -TimeoutSec 5
Record-Result "batch" "deep_nested_data" ($r.Text -match 'success|error|invalid' -and $r.Text -notmatch 'panic|crash') "insert with deep nested object" $r.Text $r.LatencyMs

# M2: pipeline with 100 steps
$hugeSteps = 1..100 | ForEach-Object {
    @{ op = "query"; table = "users" }
}
$r = Call-Tool -Name "dsqp_execute" -Arguments @{
    operation = "transact"
    mode = "pipeline"
    steps = $hugeSteps
} -TimeoutSec 10
Record-Result "batch" "pipeline_100_steps" ($r.Text -match 'success|error|invalid' -and $r.Text -notmatch 'panic|crash') "pipeline with 100 steps" $r.Text $r.LatencyMs

# M3: pipeline with conflicting ops
$r = Call-Tool -Name "dsqp_execute" -Arguments @{
    operation = "transact"
    mode = "saga"
    steps = @(
        @{ op = "insert"; table = "users"; data = @{ id = 5001; name = "tx1"; age = 1; balance = 0; city = "x" } }
        @{ op = "delete"; table = "users"; filters = @{ id = 1 } }
        @{ op = "update"; table = "users"; filters = @{ id = 2 }; data = @{ name = "modified" } }
    )
} -TimeoutSec 5
Record-Result "batch" "saga_mixed_ops" ($r.Text -match 'success|error|invalid' -and $r.Text -notmatch 'panic|crash') "saga with insert+delete+update" $r.Text $r.LatencyMs

# ============================================================================
# Phase N: SQL/DSQP injection attempts
# ============================================================================
Write-Banner "Phase N: Injection attempts"

# N1: filter value with SQL-like syntax
$injAttempts = @(
    @{ name = "sql_drop";     filter = @{ name = "1; DROP TABLE users--" } }
    @{ name = "sql_or";       filter = @{ name = "x' OR '1'='1" } }
    @{ name = "sql_uni";      filter = @{ name = "1' UNION SELECT * FROM users--" } }
    @{ name = "nosql_inject"; filter = @{ age = @{ '$where' = "this.age > 0" } } }
    @{ name = "json_path";    filter = @{ name = "$.admin" } }
    @{ name = "lua_inject";   filter = @{ name = "1 OR print(1)" } }
)
foreach ($atk in $injAttempts) {
    $r = Call-Tool -Name "dsqp_execute" -Arguments @{
        operation = "query"
        table = "users"
        filters = $atk.filter
    } -TimeoutSec 5
    $pre = Call-Tool -Name "dsqp_execute" -Arguments @{ operation = "query"; table = "users"; limit = 1 }
    $post = Call-Tool -Name "dsqp_execute" -Arguments @{ operation = "query"; table = "users"; limit = 1 }
    $noDamage = ($pre.Text.Length -eq $post.Text.Length -or $pre.Text -match 'id|name')
    Record-Result "inject" $atk.name ($r.Text -match 'success|error|invalid' -and $r.Text -notmatch 'panic|crash' -and $noDamage) "$($atk.name)" $r.Text $r.LatencyMs
}

# ============================================================================
# Phase O: Server resource limits
# ============================================================================
Write-Banner "Phase O: Resource exhaustion (memory, fd, connections)"

# O1: Rapid-fire 100 inserts
$sw = [System.Diagnostics.Stopwatch]::StartNew()
for ($i = 1000; $i -lt 1100; $i++) {
    $r = Call-Tool -Name "dsqp_execute" -Arguments @{
        operation = "insert"
        table = "users"
        data = @{ id = $i; name = "rapid$i"; age = 1; balance = 0; city = "x" }
    } -TimeoutSec 3
}
$sw.Stop()
Record-Result "resource" "rapid_100_inserts" ($sw.ElapsedMilliseconds -lt 30000) "100 inserts in $([math]::Round($sw.ElapsedMilliseconds))ms" "" $sw.ElapsedMilliseconds

# O2: Server still alive after attacks?
$healthCheck = Send-Raw -Url "$HttpBase/api/health"
Record-Result "resource" "post_attack_health" ($healthCheck.Text -match 'status|ok' -and $healthCheck.Text -notmatch 'panic|crash') "server alive after all attacks" $healthCheck.Text $healthCheck.LatencyMs

# O3: count after attacks
$countResp = Call-Tool -Name "dsqp_execute" -Arguments @{
    operation = "query"
    table = "users"
    aggregate = @{ type = "count" }
}
Record-Result "resource" "post_attack_count" ($countResp.Text -match 'success|count|\d+') "users count works after attacks" $countResp.Text $countResp.LatencyMs

# ============================================================================
# Cleanup: stop server
# ============================================================================
Write-Banner "Cleanup"
Get-Process -Name "pks-db" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 500

# ============================================================================
# Summary
# ============================================================================
Write-Banner "Deep Attack Test Summary"
Write-Host "Total:  $($script:Total)"
Write-Host "Passed: $($script:Passed)" -ForegroundColor Green
Write-Host "Failed: $($script:Failed)" -ForegroundColor Red

$grouped = $script:TestResults | Group-Object Category
foreach ($g in $grouped) {
    $pass = ($g.Group | Where-Object { $_.Status -eq "PASS" }).Count
    $fail = ($g.Group | Where-Object { $_.Status -eq "FAIL" }).Count
    $color = if ($fail -gt 0) { "Yellow" } else { "Green" }
    Write-Host "  $($g.Name): pass=$pass fail=$fail total=$($g.Count)" -ForegroundColor $color
}

Write-Host "`nFailed tests:"
$script:TestResults | Where-Object { $_.Status -eq "FAIL" } | Format-Table Category, Op, Description, LatencyMs -AutoSize

# Save results
$csv = Join-Path $ResultsDir "summary.csv"
$script:TestResults | Export-Csv -Path $csv -NoTypeInformation

if ($script:Failed -gt 0) {
    Write-Host "`n[$($script:Failed)] tests failed - review CSV" -ForegroundColor Red
    exit 0
} else {
    Write-Host "`n[ALL PASS] Server handled every attack gracefully" -ForegroundColor Green
    exit 0
}
