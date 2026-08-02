# ============================================================================
# PKS-DB DSQP Multi-Interface Verification Test
# Build output goes to D:/pks-cache/pks-db/target (via .cargo/config.toml)
# Uses ASCII-safe code for PowerShell 5 compatibility
# ============================================================================

$ErrorActionPreference = "Continue"
$ProjectRoot = "f:\datachain\pks-db"
$TestDir = Join-Path $ProjectRoot "test_fixtures\dsqp_test"
$JsonDir = Join-Path $TestDir "json"
$ResultsDir = Join-Path $TestDir "results"
$LogDir = Join-Path $TestDir "logs"

# Real build output directory (redirected via .cargo/config.toml)
$BinDir = "D:\pks-cache\pks-db\target\debug"
$CliExe = Join-Path $BinDir "pks-cli.exe"
$ServerExe = Join-Path $BinDir "pks-db.exe"
$DllPath = Join-Path $BinDir "pks_db.dll"

# CLI database file path
$DbPathFile = Join-Path $TestDir "test_db.db"

$script:Total = 0
$script:Passed = 0
$script:Failed = 0
$script:TestResults = @()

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
        [string]$Format,
        [string]$Operation,
        [bool]$Success,
        [string]$Message = "",
        [string]$Output = ""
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
        Format = $Format
        Operation = $Operation
        Status = $status
        Message = $Message
    }
    Write-Host "[$status] " -ForegroundColor $color -NoNewline
    Write-Host "[$Format] [$Operation] $Message"
    if (-not $Success -and $Output) {
        $lines = $Output -split "`n" | Select-Object -First 5
        foreach ($line in $lines) {
            Write-Host "       $line" -ForegroundColor DarkGray
        }
    }
}

# Write JSON file without BOM (critical for CLI)
function Write-JsonFile {
    param([string]$Path, [string]$Content)
    $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText($Path, $Content, $utf8NoBom)
}

# Extract DSQP result text from MCP-style JSON-RPC response (result.content[0].text)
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

function Clean-TestEnvironment {
    Write-Banner "Clean Test Environment"
    if (Test-Path $DbPathFile) { Remove-Item -Force $DbPathFile -ErrorAction SilentlyContinue }
    if (Test-Path $ResultsDir) { Remove-Item -Recurse -Force $ResultsDir -ErrorAction SilentlyContinue }
    if (Test-Path $LogDir) { Remove-Item -Recurse -Force $LogDir -ErrorAction SilentlyContinue }
    New-Item -ItemType Directory -Force -Path $ResultsDir | Out-Null
    New-Item -ItemType Directory -Force -Path $LogDir | Out-Null
    New-Item -ItemType Directory -Force -Path $JsonDir -ErrorAction SilentlyContinue | Out-Null
    Get-Process -Name "pks-db" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 500
    Write-Host "Test environment cleaned" -ForegroundColor Green
}

# ============================================================================
# Interface 1: CLI (pks-cli exec)
# ============================================================================

function Test-CLI {
    Write-Banner "Interface 1: CLI Format (pks-cli exec)"
    Write-Host "Binary: $CliExe"
    Write-Host "DB Path: $DbPathFile"

    # 1.1 init (opens/creates a persistent database file)
    Write-Host "`n--- 1.1 init database ---" -ForegroundColor Yellow
    $output = & $CliExe init $DbPathFile 2>&1
    $code = $LASTEXITCODE
    $outputStr = ($output | Out-String).Trim()
    Record-Result "cli" "init" ($code -eq 0) "init/open database (exit: $code)" $outputStr
    if ($code -ne 0) { return }

    # 1.2 create table via FFI DLL (CLI cannot create tables via DsqpRequest)
    Write-Host "`n--- 1.2 create table via FFI DLL on persistent file ---" -ForegroundColor Yellow

    # Ensure DLL is in test working directory
    Copy-Item -Path $DllPath -Destination (Join-Path $TestDir "pks_db.dll") -Force -ErrorAction SilentlyContinue

    # Write C# helper to create table on the persistent file path
    $setupCs = Join-Path $TestDir "setup_table.cs"
    $setupCode = @'
using System;
using System.Runtime.InteropServices;
using System.Text;

class SetupTable {
    [DllImport("pks_db", CallingConvention = CallingConvention.Cdecl)]
    static extern ulong pks_db_open(IntPtr pathPtr, ulong pathLen);

    [DllImport("pks_db", CallingConvention = CallingConvention.Cdecl)]
    static extern int pks_db_create_table(ulong handle, IntPtr jsonPtr, ulong jsonLen);

    [DllImport("pks_db", CallingConvention = CallingConvention.Cdecl)]
    static extern void pks_db_close(ulong handle);

    static int Main(string[] args) {
        if (args.Length < 1) { Console.WriteLine("ERROR: need db path arg"); return 1; }
        string path = args[0];
        byte[] pathBytes = Encoding.UTF8.GetBytes(path);
        IntPtr pathPtr = Marshal.AllocHGlobal(pathBytes.Length);
        Marshal.Copy(pathBytes, 0, pathPtr, pathBytes.Length);
        ulong handle = pks_db_open(pathPtr, (ulong)pathBytes.Length);
        Marshal.FreeHGlobal(pathPtr);
        if (handle == 0) { Console.WriteLine("FAIL: open failed"); return 1; }

        string tableJson = "{\"table_name\":\"users\",\"fields\":[{\"name\":\"id\",\"field_type\":\"i64\",\"primary_key\":true},{\"name\":\"name\",\"field_type\":\"string\"},{\"name\":\"age\",\"field_type\":\"i64\"},{\"name\":\"city\",\"field_type\":\"string\"}]}";
        byte[] jsonBytes = Encoding.UTF8.GetBytes(tableJson);
        IntPtr jsonPtr = Marshal.AllocHGlobal(jsonBytes.Length);
        Marshal.Copy(jsonBytes, 0, jsonPtr, jsonBytes.Length);
        int ret = pks_db_create_table(handle, jsonPtr, (ulong)jsonBytes.Length);
        Marshal.FreeHGlobal(jsonPtr);
        pks_db_close(handle);
        if (ret == 0) { Console.WriteLine("OK: table created"); return 0; }
        else { Console.WriteLine("FAIL: create_table ret=" + ret); return 1; }
    }
}
'@
    Write-JsonFile -Path $setupCs -Content $setupCode

    # Find C# compiler
    $cscExe2 = "${env:WINDIR}\Microsoft.NET\Framework64\v4.0.30319\csc.exe"
    if (-not (Test-Path $cscExe2)) {
        Record-Result "cli" "create_table" $false "No C# compiler for FFI setup" ""
        return
    }

    $setupExe = Join-Path $TestDir "setup_table.exe"
    Push-Location $TestDir
    try {
        $compileOut = & $cscExe2 /nologo /target:exe /out:setup_table.exe setup_table.cs 2>&1
        $compileOk = $LASTEXITCODE -eq 0 -and (Test-Path $setupExe)
    } finally { Pop-Location }

    if (-not $compileOk) {
        Record-Result "cli" "create_table" $false "C# setup_table compile failed" ($compileOut -join "`n")
        return
    }

    Push-Location $TestDir
    try {
        $setupOutput = & ".\setup_table.exe" $DbPathFile 2>&1
    } finally { Pop-Location }
    $setupStr = ($setupOutput | Out-String).Trim()
    $success = $setupStr -match 'OK: table created'
    Record-Result "cli" "create_table" $success "create users table via FFI on $DbPathFile" $setupStr

    # 1.3 insert #1
    Write-Host "`n--- 1.3 insert #1 ---" -ForegroundColor Yellow
    $insertJson = '{"operation":"insert","table":"users","data":{"id":1,"name":"Alice","age":25,"city":"Beijing"}}'
    $insertFile = Join-Path $JsonDir "cli_insert.json"
    Write-JsonFile -Path $insertFile -Content $insertJson
    $output = & $CliExe exec $DbPathFile $insertFile 2>&1
    $outputStr = ($output | Out-String).Trim()
    $code = $LASTEXITCODE
    $success = $code -eq 0 -and $outputStr -match 'success'
    Record-Result "cli" "insert" $success "insert [1, Alice, 25, Beijing] (exit: $code)" $outputStr

    # 1.4 insert #2
    $insertJson2 = '{"operation":"insert","table":"users","data":{"id":2,"name":"Bob","age":30,"city":"Shanghai"}}'
    $insertFile2 = Join-Path $JsonDir "cli_insert2.json"
    Write-JsonFile -Path $insertFile2 -Content $insertJson2
    $output = & $CliExe exec $DbPathFile $insertFile2 2>&1
    $outputStr = ($output | Out-String).Trim()
    $code = $LASTEXITCODE
    $success = $code -eq 0 -and $outputStr -match 'success'
    Record-Result "cli" "insert2" $success "insert [2, Bob, 30, Shanghai] (exit: $code)" $outputStr

    # NOTE: CLI exec is a single-shot process. Data persistence across separate
    # CLI invocations depends on PksDb flush-on-close behavior. If data does not
    # persist, select/update/delete tests will reflect empty data.

    # 1.5 select all
    Write-Host "`n--- 1.5 select all ---" -ForegroundColor Yellow
    $selectJson = '{"operation":"select","table":"users"}'
    $selectFile = Join-Path $JsonDir "cli_select.json"
    Write-JsonFile -Path $selectFile -Content $selectJson
    $output = & $CliExe exec $DbPathFile $selectFile 2>&1
    $outputStr = ($output | Out-String).Trim()
    $code = $LASTEXITCODE
    $hasData = $outputStr -match 'Alice'
    if ($code -eq 0 -and -not $hasData) {
        Record-Result "cli" "select_all" $false "query returned empty (data not persisted across CLI processes, exit: $code)" $outputStr
    } else {
        $success = $code -eq 0 -and $hasData
        Record-Result "cli" "select_all" $success "query all users (exit: $code)" $outputStr
    }

    # 1.6 select with filter
    Write-Host "`n--- 1.6 select with filter (age > 20) ---" -ForegroundColor Yellow
    $selectFilterJson = '{"operation":"select","table":"users","filters":{"age":{"$gt":20}}}'
    $selectFilterFile = Join-Path $JsonDir "cli_select_filter.json"
    Write-JsonFile -Path $selectFilterFile -Content $selectFilterJson
    $output = & $CliExe exec $DbPathFile $selectFilterFile 2>&1
    $outputStr = ($output | Out-String).Trim()
    $code = $LASTEXITCODE
    $hasData = $outputStr -match 'Alice'
    if ($code -eq 0 -and -not $hasData) {
        Record-Result "cli" "select_filter" $false "filter query returned empty (data persistence limitation, exit: $code)" $outputStr
    } else {
        $success = $code -eq 0 -and $hasData
        Record-Result "cli" "select_filter" $success "query age > 20 (exit: $code)" $outputStr
    }

    # 1.7 update
    Write-Host "`n--- 1.7 update ---" -ForegroundColor Yellow
    $updateJson = '{"operation":"update","table":"users","filters":{"name":"Alice"},"data":{"age":26}}'
    $updateFile = Join-Path $JsonDir "cli_update.json"
    Write-JsonFile -Path $updateFile -Content $updateJson
    $output = & $CliExe exec $DbPathFile $updateFile 2>&1
    $outputStr = ($output | Out-String).Trim()
    $code = $LASTEXITCODE
    $success = $code -eq 0 -and ($outputStr -match 'success' -or $outputStr -match 'updated')
    Record-Result "cli" "update" $success "update Alice age 26 (exit: $code)" $outputStr

    # 1.8 delete
    Write-Host "`n--- 1.8 delete ---" -ForegroundColor Yellow
    $deleteJson = '{"operation":"delete","table":"users","filters":{"name":"Bob"}}'
    $deleteFile = Join-Path $JsonDir "cli_delete.json"
    Write-JsonFile -Path $deleteFile -Content $deleteJson
    $output = & $CliExe exec $DbPathFile $deleteFile 2>&1
    $outputStr = ($output | Out-String).Trim()
    $code = $LASTEXITCODE
    $success = $code -eq 0 -and ($outputStr -match 'success' -or $outputStr -match 'deleted')
    Record-Result "cli" "delete" $success "delete Bob (exit: $code)" $outputStr
}

# ============================================================================
# Interface 2: HTTP (POST /dsqp)
# ============================================================================

function Test-HTTP {
    param([int]$Port = 3300)
    Write-Banner "Interface 2: HTTP Format (POST /dsqp)"
    Write-Host "Binary: $ServerExe"
    Write-Host "Endpoint: http://127.0.0.1:$Port/dsqp"

    # Set env for insecure local testing
    $env:PKS_SERVER_ALLOW_INSECURE = "1"

    # 2.1 start HTTP server
    Write-Host "`n--- 2.1 start HTTP server ---" -ForegroundColor Yellow
    $logFile = Join-Path $LogDir "http_server.log"
    $serverProcess = Start-Process -FilePath $ServerExe -ArgumentList "--server=127.0.0.1:$Port" -RedirectStandardOutput $logFile -RedirectStandardError "$logFile.err" -NoNewWindow -PassThru
    Start-Sleep -Seconds 3
    if ($serverProcess.HasExited) {
        $errContent = ""
        if (Test-Path "$logFile.err") { $errContent = Get-Content "$logFile.err" -Raw }
        Record-Result "http" "startup" $false "HTTP server failed to start" $errContent
        return
    }
    Record-Result "http" "startup" $true "HTTP server started (PID: $($serverProcess.Id), port: $Port)"

    try {
        $headers = @{ "Content-Type" = "application/json" }

        # 2.2 create_table
        Write-Host "`n--- 2.2 HTTP create_table ---" -ForegroundColor Yellow
        $body = '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"create_table","arguments":{"table_name":"users","fields":[{"name":"id","field_type":"i64","primary_key":true},{"name":"name","field_type":"string"},{"name":"age","field_type":"i64"},{"name":"city","field_type":"string"}]}}}'
        try {
            $response = Invoke-RestMethod -Uri "http://127.0.0.1:$Port/dsqp" -Method Post -Body $body -ContentType "application/json" -TimeoutSec 10
            $resultStr = Get-DsqpText $response
            $success = $resultStr -match '"status":"ok"' -or $resultStr -match '"table":"users"'
            Record-Result "http" "create_table" $success "HTTP create users table" $resultStr
        } catch {
            Record-Result "http" "create_table" $false "HTTP create_table failed" $_.Exception.Message
        }

        # 2.3 insert
        Write-Host "`n--- 2.3 HTTP insert #1 ---" -ForegroundColor Yellow
        $body = '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"insert","table":"users","data":{"id":1,"name":"Alice","age":25,"city":"Beijing"}}}}'
        try {
            $response = Invoke-RestMethod -Uri "http://127.0.0.1:$Port/dsqp" -Method Post -Body $body -ContentType "application/json" -TimeoutSec 10
            $resultStr = Get-DsqpText $response
            $success = $resultStr -match 'success' -or $resultStr -match 'inserted'
            Record-Result "http" "insert" $success "HTTP insert data" $resultStr
        } catch {
            Record-Result "http" "insert" $false "HTTP insert failed" $_.Exception.Message
        }

        # 2.4 insert #2
        $body = '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"insert","table":"users","data":{"id":2,"name":"Bob","age":30,"city":"Shanghai"}}}}'
        try {
            $response = Invoke-RestMethod -Uri "http://127.0.0.1:$Port/dsqp" -Method Post -Body $body -ContentType "application/json" -TimeoutSec 10
            $resultStr = Get-DsqpText $response
            $success = $resultStr -match 'success' -or $resultStr -match 'inserted'
            Record-Result "http" "insert2" $success "HTTP insert #2" $resultStr
        } catch {
            Record-Result "http" "insert2" $false "HTTP insert2 failed" $_.Exception.Message
        }

        # 2.5 select
        Write-Host "`n--- 2.5 HTTP select ---" -ForegroundColor Yellow
        $body = '{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"query","table":"users"}}}'
        try {
            $response = Invoke-RestMethod -Uri "http://127.0.0.1:$Port/dsqp" -Method Post -Body $body -ContentType "application/json" -TimeoutSec 10
            $resultStr = Get-DsqpText $response
            $success = $resultStr -match 'Alice' -and $resultStr -match 'Bob'
            Record-Result "http" "select" $success "HTTP query all users" $resultStr
        } catch {
            Record-Result "http" "select" $false "HTTP select failed" $_.Exception.Message
        }

        # 2.6 select with filter
        Write-Host "`n--- 2.6 HTTP select with filter (age > 20) ---" -ForegroundColor Yellow
        $body = '{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"query","table":"users","filters":{"age":{"$gt":20}}}}}'
        try {
            $response = Invoke-RestMethod -Uri "http://127.0.0.1:$Port/dsqp" -Method Post -Body $body -ContentType "application/json" -TimeoutSec 10
            $resultStr = Get-DsqpText $response
            $success = $resultStr -match 'Alice' -or $resultStr -match 'Bob'
            Record-Result "http" "select_filter" $success "HTTP query age > 20" $resultStr
        } catch {
            Record-Result "http" "select_filter" $false "HTTP select_filter failed" $_.Exception.Message
        }

        # 2.7 update
        Write-Host "`n--- 2.7 HTTP update ---" -ForegroundColor Yellow
        $body = '{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"update","table":"users","filters":{"name":"Alice"},"data":{"age":26}}}}'
        try {
            $response = Invoke-RestMethod -Uri "http://127.0.0.1:$Port/dsqp" -Method Post -Body $body -ContentType "application/json" -TimeoutSec 10
            $resultStr = Get-DsqpText $response
            $success = $resultStr -match 'success' -or $resultStr -match 'updated'
            Record-Result "http" "update" $success "HTTP update Alice age 26" $resultStr
        } catch {
            Record-Result "http" "update" $false "HTTP update failed" $_.Exception.Message
        }

        # 2.8 delete
        Write-Host "`n--- 2.8 HTTP delete ---" -ForegroundColor Yellow
        $body = '{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"delete","table":"users","filters":{"name":"Bob"}}}}'
        try {
            $response = Invoke-RestMethod -Uri "http://127.0.0.1:$Port/dsqp" -Method Post -Body $body -ContentType "application/json" -TimeoutSec 10
            $resultStr = Get-DsqpText $response
            $success = $resultStr -match 'success' -or $resultStr -match 'deleted'
            Record-Result "http" "delete" $success "HTTP delete Bob" $resultStr
        } catch {
            Record-Result "http" "delete" $false "HTTP delete failed" $_.Exception.Message
        }
    } finally {
        # 2.9 shutdown
        Write-Host "`n--- 2.9 shutdown HTTP server ---" -ForegroundColor Yellow
        if (-not $serverProcess.HasExited) {
            Stop-Process -Id $serverProcess.Id -Force -ErrorAction SilentlyContinue
            Start-Sleep -Milliseconds 500
        }
        Record-Result "http" "shutdown" $true "HTTP server stopped"
    }
}

# ============================================================================
# Interface 3: MCP Protocol (full JSON-RPC over stdio)
# ============================================================================

function Test-MCP {
    Write-Banner "Interface 3: MCP Protocol (initialize + tools/list + tools/call)"
    Write-Host "Binary: $ServerExe --dsqp"
    Write-Host "Transport: stdio (JSON-RPC 2.0)"

    # 3.1 initialize (via file-based stdin, stderr separated)
    Write-Host "`n--- 3.1 MCP initialize ---" -ForegroundColor Yellow
    $initReq = '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"dsqp-test","version":"1.0"}}}'
    $initFile = Join-Path $ResultsDir "mcp_init.txt"
    $initOut = Join-Path $ResultsDir "mcp_init_out.txt"
    Write-JsonFile -Path $initFile -Content $initReq
    $initProc = Start-Process -FilePath $ServerExe -ArgumentList "--dsqp" -RedirectStandardInput $initFile -RedirectStandardOutput $initOut -RedirectStandardError "$initOut.err" -NoNewWindow -PassThru
    $initProc.WaitForExit(10000) | Out-Null
    $initResp = if (Test-Path $initOut) { Get-Content $initOut -Raw } else { "" }
    $success = $initResp -match '"protocolVersion"'
    Record-Result "mcp" "initialize" $success "MCP handshake (2025-11-25)" $initResp

    # 3.2-3.8 batch requests via stdin
    Write-Host "`n--- 3.2-3.8 MCP tool calls (create_table + CRUD) ---" -ForegroundColor Yellow
    $mcpRequests = @(
        '{"jsonrpc":"2.0","id":2,"method":"tools/list"}',
        '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"create_table","arguments":{"table_name":"users","fields":[{"name":"id","field_type":"i64","primary_key":true},{"name":"name","field_type":"string"},{"name":"age","field_type":"i64"},{"name":"city","field_type":"string"}]}}}',
        '{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"insert","table":"users","data":{"id":1,"name":"Alice","age":25,"city":"Beijing"}}}}',
        '{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"insert","table":"users","data":{"id":2,"name":"Bob","age":30,"city":"Shanghai"}}}}',
        '{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"query","table":"users"}}}',
        '{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"update","table":"users","filters":{"name":"Alice"},"data":{"age":26}}}}',
        '{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"delete","table":"users","filters":{"name":"Bob"}}}}'
    ) -join "`n"

    $stdinFile = Join-Path $ResultsDir "mcp_stdin.txt"
    $stdoutFile = Join-Path $ResultsDir "mcp_stdout.txt"
    $stderrFile = Join-Path $ResultsDir "mcp_stderr.txt"
    Write-JsonFile -Path $stdinFile -Content $mcpRequests

    $proc = Start-Process -FilePath $ServerExe -ArgumentList "--dsqp" -RedirectStandardInput $stdinFile -RedirectStandardOutput $stdoutFile -RedirectStandardError $stderrFile -NoNewWindow -PassThru
    $exited = $proc.WaitForExit(15000)
    if (-not $exited) {
        Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
    }
    Start-Sleep -Milliseconds 500

    $allResponses = ""
    if (Test-Path $stdoutFile) { $allResponses += (Get-Content $stdoutFile -Raw) }
    $responseLines = $allResponses -split "`n" | Where-Object { $_ -match '"jsonrpc"' }
    $parsedResponses = @()
    foreach ($line in $responseLines) {
        try {
            $r = $line | ConvertFrom-Json -ErrorAction SilentlyContinue
            if ($r.id) { $parsedResponses += $r }
        } catch {}
    }

    function Find-ResponseById {
        param([array]$Responses, [int]$Id)
        foreach ($r in $Responses) {
            if ($r.id -eq $Id) { return $r }
        }
        return $null
    }

    # 3.2 tools/list (count via regex on raw line: PS 5.1 ConvertFrom-Json
    # cannot reliably traverse the deeply nested tool inputSchema)
    $toolsLine = $responseLines | Where-Object { $_ -match '"id":2' } | Select-Object -First 1
    $toolCount = 0
    if ($toolsLine) {
        $toolCount = ([regex]::Matches($toolsLine, '"name":"(dsqp_execute|create_table|list_tables|get_stats|admin)"')).Count
    }
    $success = $toolCount -gt 0
    Record-Result "mcp" "tools_list" $success "MCP tools list ($toolCount tools)" $toolsLine

    # 3.3 create_table
    $r = Find-ResponseById $parsedResponses 3
    $rStr = Get-DsqpText $r
    $success = $null -ne $r -and ($rStr -match '"status":"ok"' -or $rStr -match '"table":"users"')
    Record-Result "mcp" "create_table" $success "MCP create table" $rStr

    # 3.4 insert
    $r = Find-ResponseById $parsedResponses 4
    $rStr = Get-DsqpText $r
    $success = $null -ne $r -and ($rStr -match 'success' -or $rStr -match 'inserted')
    Record-Result "mcp" "insert" $success "MCP insert #1" $rStr

    # 3.5 insert #2
    $r = Find-ResponseById $parsedResponses 5
    $rStr = Get-DsqpText $r
    $success = $null -ne $r -and ($rStr -match 'success' -or $rStr -match 'inserted')
    Record-Result "mcp" "insert2" $success "MCP insert #2" $rStr

    # 3.6 query
    $r = Find-ResponseById $parsedResponses 6
    $rStr = Get-DsqpText $r
    $success = $null -ne $r -and ($rStr -match 'Alice' -and $rStr -match 'Bob')
    Record-Result "mcp" "query" $success "MCP query all" $rStr

    # 3.7 update
    $r = Find-ResponseById $parsedResponses 7
    $rStr = Get-DsqpText $r
    $success = $null -ne $r -and ($rStr -match 'success' -or $rStr -match 'updated')
    Record-Result "mcp" "update" $success "MCP update" $rStr

    # 3.8 delete
    $r = Find-ResponseById $parsedResponses 8
    $rStr = Get-DsqpText $r
    $success = $null -ne $r -and ($rStr -match 'success' -or $rStr -match 'deleted')
    Record-Result "mcp" "delete" $success "MCP delete" $rStr
}

# ============================================================================
# Interface 4: stdio (simplified JSON-RPC, no MCP handshake)
# ============================================================================

function Test-Stdio {
    Write-Banner "Interface 4: stdio Format (direct JSON-RPC, no initialize)"
    Write-Host "Binary: $ServerExe --dsqp"
    Write-Host "Note: stdio transport, simplified protocol (skip MCP handshake)"

    $stdioRequests = @(
        '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"create_table","arguments":{"table_name":"users","fields":[{"name":"id","field_type":"i64","primary_key":true},{"name":"name","field_type":"string"},{"name":"age","field_type":"i64"},{"name":"city","field_type":"string"}]}}}',
        '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"insert","table":"users","data":{"id":1,"name":"Alice","age":25,"city":"Beijing"}}}}',
        '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"insert","table":"users","data":{"id":2,"name":"Bob","age":30,"city":"Shanghai"}}}}',
        '{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"query","table":"users"}}}',
        '{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"update","table":"users","filters":{"name":"Alice"},"data":{"age":26}}}}',
        '{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"delete","table":"users","filters":{"name":"Bob"}}}}'
    ) -join "`n"

    $stdinFile = Join-Path $ResultsDir "stdio_stdin.txt"
    $stdoutFile = Join-Path $ResultsDir "stdio_stdout.txt"
    $stderrFile = Join-Path $ResultsDir "stdio_stderr.txt"
    Write-JsonFile -Path $stdinFile -Content $stdioRequests

    Write-Host "`n--- 4.1-4.6 stdio CRUD test ---" -ForegroundColor Yellow
    $proc = Start-Process -FilePath $ServerExe -ArgumentList "--dsqp" -RedirectStandardInput $stdinFile -RedirectStandardOutput $stdoutFile -RedirectStandardError $stderrFile -NoNewWindow -PassThru
    $exited = $proc.WaitForExit(15000)
    if (-not $exited) {
        Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
    }
    Start-Sleep -Milliseconds 500

    $allResponses = ""
    if (Test-Path $stdoutFile) { $allResponses += (Get-Content $stdoutFile -Raw) }
    $responseLines = $allResponses -split "`n" | Where-Object { $_ -match '"jsonrpc"' }
    $parsedResponses = @()
    foreach ($line in $responseLines) {
        try {
            $r = $line | ConvertFrom-Json -ErrorAction SilentlyContinue
            if ($r.id) { $parsedResponses += $r }
        } catch {}
    }

    function Find-StdioResp {
        param([array]$Responses, [int]$Id)
        foreach ($r in $Responses) {
            if ($r.id -eq $Id) { return $r }
        }
        return $null
    }

    $ops = @(
        @{Id=1; Name="create_table"; Check="ok"},
        @{Id=2; Name="insert"; Check="success"},
        @{Id=3; Name="insert2"; Check="success"},
        @{Id=4; Name="query"; Check="Alice"},
        @{Id=5; Name="update"; Check="success"},
        @{Id=6; Name="delete"; Check="success"}
    )
    foreach ($op in $ops) {
        $r = Find-StdioResp $parsedResponses $op.Id
        $rStr = Get-DsqpText $r
        $success = $null -ne $r -and $rStr -match $op.Check
        Record-Result "stdio" $op.Name $success "stdio $($op.Name)" $rStr
    }
}

# ============================================================================
# Interface 5: DLL/FFI (C# loads pks_db.dll)
# ============================================================================

function Test-DLL {
    Write-Banner "Interface 5: DLL/FFI Format (C# loads pks_db.dll)"
    Write-Host "DLL: $DllPath"

    if (-not (Test-Path $DllPath)) {
        Record-Result "dll" "load" $false "pks_db.dll not found: $DllPath" ""
        return
    }

    # Copy DLL to test working directory
    $workDir = $TestDir
    Copy-Item -Path $DllPath -Destination (Join-Path $workDir "pks_db.dll") -Force -ErrorAction SilentlyContinue
    Copy-Item -Path "$DllPath.lib" -Destination (Join-Path $workDir "pks_db.dll.lib") -Force -ErrorAction SilentlyContinue

    # Find csc.exe (C# compiler)
    $cscExe = $null
    $cscPaths = @(
        "${env:ProgramFiles}\Microsoft Visual Studio\2022\Enterprise\MSBuild\Current\Bin\Roslyn\csc.exe",
        "${env:ProgramFiles}\Microsoft Visual Studio\2022\Professional\MSBuild\Current\Bin\Roslyn\csc.exe",
        "${env:ProgramFiles}\Microsoft Visual Studio\2022\Community\MSBuild\Current\Bin\Roslyn\csc.exe",
        "${env:ProgramFiles}\Microsoft Visual Studio\2022\BuildTools\MSBuild\Current\Bin\Roslyn\csc.exe",
        "${env:ProgramFiles(x86)}\Microsoft Visual Studio\2022\BuildTools\MSBuild\Current\Bin\Roslyn\csc.exe",
        "${env:WINDIR}\Microsoft.NET\Framework64\v4.0.30319\csc.exe"
    )
    foreach ($p in $cscPaths) {
        if (Test-Path $p) { $cscExe = $p; break }
    }

    if (-not $cscExe) {
        Record-Result "dll" "compile" $false "No C# compiler found (csc.exe)" ""
        return
    }

    # Write C# code
    $csFile = Join-Path $workDir "ffi_test.cs"
    $csCode = @'
using System;
using System.Runtime.InteropServices;
using System.Text;

class FfiTest {
    [DllImport("pks_db", CallingConvention = CallingConvention.Cdecl)]
    static extern ulong pks_db_open(IntPtr pathPtr, ulong pathLen);

    [DllImport("pks_db", CallingConvention = CallingConvention.Cdecl)]
    static extern IntPtr pks_db_execute(ulong handle, IntPtr inputPtr, ulong inputLen);

    [DllImport("pks_db", CallingConvention = CallingConvention.Cdecl)]
    static extern int pks_db_create_table(ulong handle, IntPtr jsonPtr, ulong jsonLen);

    [DllImport("pks_db", CallingConvention = CallingConvention.Cdecl)]
    static extern void pks_db_close(ulong handle);

    [DllImport("pks_db", CallingConvention = CallingConvention.Cdecl)]
    static extern ulong pks_db_result_len();

    static IntPtr StrToPtr(string s) {
        byte[] bytes = Encoding.UTF8.GetBytes(s);
        IntPtr ptr = Marshal.AllocHGlobal(bytes.Length);
        Marshal.Copy(bytes, 0, ptr, bytes.Length);
        return ptr;
    }

    static string CallExecute(ulong handle, string json) {
        IntPtr jsonPtr = StrToPtr(json);
        int jsonLen = Encoding.UTF8.GetByteCount(json);
        IntPtr resultPtr = pks_db_execute(handle, jsonPtr, (ulong)jsonLen);
        Marshal.FreeHGlobal(jsonPtr);
        if (resultPtr == IntPtr.Zero) return "{\"error\":\"null result\"}";
        int len = (int)pks_db_result_len();
        byte[] bytes = new byte[len];
        Marshal.Copy(resultPtr, bytes, 0, len);
        return Encoding.UTF8.GetString(bytes);
    }

    static int Main() {
        int passed = 0, failed = 0;
        ulong handle = 0;
        try {
            handle = pks_db_open(IntPtr.Zero, 0);
            if (handle == 0) { Console.WriteLine("FAIL: pks_db_open"); return 1; }
            Console.WriteLine("PASS: pks_db_open (handle=" + handle + ")");
            passed++;

            string tableJson = "{\"table_name\":\"users\",\"fields\":[{\"name\":\"id\",\"field_type\":\"i64\",\"primary_key\":true},{\"name\":\"name\",\"field_type\":\"string\"},{\"name\":\"age\",\"field_type\":\"i64\"},{\"name\":\"city\",\"field_type\":\"string\"}]}";
            IntPtr tablePtr = StrToPtr(tableJson);
            int ret = pks_db_create_table(handle, tablePtr, (ulong)Encoding.UTF8.GetByteCount(tableJson));
            Marshal.FreeHGlobal(tablePtr);
            if (ret == 0) { Console.WriteLine("PASS: pks_db_create_table"); passed++; }
            else { Console.WriteLine("FAIL: pks_db_create_table ret=" + ret); failed++; }

            string r = CallExecute(handle, "{\"operation\":\"insert\",\"table\":\"users\",\"data\":{\"id\":1,\"name\":\"Alice\",\"age\":25,\"city\":\"Beijing\"}}");
            if (r.Contains("success") || r.Contains("inserted")) { Console.WriteLine("PASS: insert #1"); passed++; }
            else { Console.WriteLine("FAIL: insert #1: " + r); failed++; }

            r = CallExecute(handle, "{\"operation\":\"insert\",\"table\":\"users\",\"data\":{\"id\":2,\"name\":\"Bob\",\"age\":30,\"city\":\"Shanghai\"}}");
            if (r.Contains("success") || r.Contains("inserted")) { Console.WriteLine("PASS: insert #2"); passed++; }
            else { Console.WriteLine("FAIL: insert #2: " + r); failed++; }

            r = CallExecute(handle, "{\"operation\":\"select\",\"table\":\"users\"}");
            if (r.Contains("Alice") && r.Contains("Bob")) { Console.WriteLine("PASS: select"); passed++; }
            else { Console.WriteLine("FAIL: select: " + r); failed++; }

            r = CallExecute(handle, "{\"operation\":\"update\",\"table\":\"users\",\"filters\":{\"name\":\"Alice\"},\"data\":{\"age\":26}}");
            if (r.Contains("success") || r.Contains("updated")) { Console.WriteLine("PASS: update"); passed++; }
            else { Console.WriteLine("FAIL: update: " + r); failed++; }

            r = CallExecute(handle, "{\"operation\":\"delete\",\"table\":\"users\",\"filters\":{\"name\":\"Bob\"}}");
            if (r.Contains("success") || r.Contains("deleted")) { Console.WriteLine("PASS: delete"); passed++; }
            else { Console.WriteLine("FAIL: delete: " + r); failed++; }

        } catch (Exception ex) {
            Console.WriteLine("FAIL: exception: " + ex.Message);
            failed++;
        } finally {
            if (handle != 0) pks_db_close(handle);
        }
        Console.WriteLine("RESULT: passed=" + passed + " failed=" + failed);
        return failed > 0 ? 1 : 0;
    }
}
'@
    Write-JsonFile -Path $csFile -Content $csCode

    # Compile
    $exeFile = Join-Path $workDir "ffi_test.exe"
    Remove-Item $exeFile -ErrorAction SilentlyContinue
    Push-Location $workDir
    try {
        $compileOutput = & $cscExe /nologo /target:exe /out:ffi_test.exe ffi_test.cs 2>&1
        $compileOk = $LASTEXITCODE -eq 0 -and (Test-Path $exeFile)
    } finally {
        Pop-Location
    }
    if (-not $compileOk) {
        Record-Result "dll" "compile" $false "C# compile failed" ($compileOutput -join "`n")
        return
    }
    Record-Result "dll" "compile" $true "C# test program compiled"

    # Run FFI tests
    Write-Host "`n--- 5.2-5.7 Run FFI tests ---" -ForegroundColor Yellow
    Push-Location $workDir
    try {
        $runOutput = & ".\ffi_test.exe" 2>&1
    } finally {
        Pop-Location
    }
    $runStr = ($runOutput | Out-String)

    # Parse results
    $success = $runStr -match 'PASS: pks_db_open'
    Record-Result "dll" "open" $success "FFI open database"

    $success = $runStr -match 'PASS: pks_db_create_table'
    Record-Result "dll" "create_table" $success "FFI create table"

    $success = $runStr -match 'PASS: insert #1'
    Record-Result "dll" "insert" $success "FFI insert #1"

    $success = $runStr -match 'PASS: insert #2'
    Record-Result "dll" "insert2" $success "FFI insert #2"

    $success = $runStr -match 'PASS: select'
    Record-Result "dll" "select" $success "FFI select"

    $success = $runStr -match 'PASS: update'
    Record-Result "dll" "update" $success "FFI update"

    $success = $runStr -match 'PASS: delete'
    Record-Result "dll" "delete" $success "FFI delete"

    $success = $runStr -notmatch 'FAIL:.*exception'
    Record-Result "dll" "close" $success "FFI close database"
}

# ============================================================================
# Main flow
# ============================================================================

function Show-Summary {
    Write-Banner "Test Results Summary"
    Write-Host "Total: $script:Total" -ForegroundColor White
    Write-Host "Passed: $script:Passed" -ForegroundColor Green
    Write-Host "Failed: $script:Failed" -ForegroundColor Red
    Write-Host ""
    Write-Host "By interface:" -ForegroundColor Cyan
    $byFormat = $script:TestResults | Group-Object Format
    foreach ($g in $byFormat) {
        $pass = ($g.Group | Where-Object { $_.Status -eq "PASS" }).Count
        $fail = ($g.Group | Where-Object { $_.Status -eq "FAIL" }).Count
        Write-Host ("  {0,-8} passed: {1} failed: {2} total: {3}" -f $g.Name, $pass, $fail, $g.Count)
    }
    Write-Host ""
    Write-Host "Detailed results:" -ForegroundColor Cyan
    $script:TestResults | Format-Table -AutoSize
    $script:TestResults | Export-Csv -Path (Join-Path $ResultsDir "summary.csv") -NoTypeInformation -Encoding UTF8
}

# Check dependencies
Write-Banner "PKS-DB DSQP Multi-Interface Verification Test"
Write-Host "Project Root: $ProjectRoot"
Write-Host "Test Dir: $TestDir"
Write-Host "Bin Dir: $BinDir"
$missing = @()
if (-not (Test-Path $CliExe)) { $missing += "pks-cli.exe" }
if (-not (Test-Path $ServerExe)) { $missing += "pks-db.exe" }
if (-not (Test-Path $DllPath)) { $missing += "pks_db.dll" }
if ($missing.Count -gt 0) {
    Write-Host "ERROR: Missing binaries: $($missing -join ', ')" -ForegroundColor Red
    exit 1
}
Write-Host "All binaries ready" -ForegroundColor Green

Clean-TestEnvironment
Test-CLI
Test-HTTP
Test-MCP
Test-Stdio
Test-DLL
Show-Summary

if ($script:Failed -gt 0) {
    Write-Host "`n[WARNING] $($script:Failed) tests failed" -ForegroundColor Yellow
    exit 1
} else {
    Write-Host "`n[SUCCESS] All $($script:Total) tests passed!" -ForegroundColor Green
    exit 0
}