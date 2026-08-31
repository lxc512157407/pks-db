# pks-db watch script. Loop until 18:00.
# tests + fuzz(10) + light benches + tpch + heavy benches(mem gate)

$ErrorActionPreference='SilentlyContinue'
Start-Transcript -Path "$PSScriptRoot\reports\watch_session.log" -Append | Out-Null

# FIX 2026-08-28: 值守必须从仓库根目录跑，否则 cargo 找不到 Cargo.toml（昨日全批次假成功的根因）
Set-Location (Join-Path $PSScriptRoot '..')
Write-Host "workdir: $(Get-Location)"

# 夜间值守：若当前已过 19:00，deadline 顺延到次日 10:00（用户 2026-08-29 拍板：跑满到 10 点）
$dl = Get-Date "19:00"
if ((Get-Date) -ge $dl) { $dl = (Get-Date "10:00").AddDays(1) }
$deadline = $dl

function Wait-ForSlot {
    param($label)
    # FIX 2026-08-30 白等 10h 教训：soak_tests 类 24h 长跑只占 2.4GB，旧逻辑
    # "见 cargo 就等"让循环从 19:49 排到 05:33 一批没跑。
    # 终版（用户拍板）：只看内存，不数进程个数——内存才是真约束；
    # 同 target 目录的 cargo 自带文件锁排队，多一个也只是等锁不压机器。
    # 门：空闲 ≥12GB（轻批次 2-4GB + 3GB 余量 + 缓存波动带）即走。
    # 外部 cargo 数量仅记录用于排查，不拦截。排除自家 fuzz 残留进程。
    while ($true) {
        $cargo = Get-CimInstance Win32_Process | Where-Object {
            $_.Name -match 'cargo|rustc' -and $_.CommandLine -notmatch [regex]::Escape('pks-db\fuzz')
        }
        if (-not $cargo) { return }
        $freeGb = (Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory / 1MB
        if ($freeGb -ge 12) {
            Write-Host "[$label] parallel-ok: ext=$(@($cargo).Count), free $([math]::Round($freeGb,1))GB"
            return
        }
        Write-Host "[$label] waiting: ext=$(@($cargo).Count), free=$([math]::Round($freeGb,1))GB < 12GB"
        Start-Sleep -Seconds 15
        if ((Get-Date) -ge $deadline) { return }
    }
}

function Run-Guarded {
    param($Label, $Command)
    if ((Get-Date) -ge $deadline) { return }
    Write-Host "=== $Label start: $(Get-Date -Format HH:mm:ss)"
    Wait-ForSlot $Label
    if ((Get-Date) -ge $deadline) { return }
    $freeGb = (Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory / 1MB
    $rounded = [math]::Round($freeGb, 1)
    Write-Host "[$Label] free mem: $rounded GB"
    if ($freeGb -lt 8) {
        Write-Host "[$Label] mem below 8GB, skip"
        return
    }
    $env:CARGO_BUILD_JOBS = 4
    Invoke-Expression $Command
    # FIX 2026-08-28: 记录退出码，秒退/失败不再伪装成 done
    Write-Host "[$Label] exit code: $LASTEXITCODE"
    Write-Host "=== $Label done: $(Get-Date -Format HH:mm:ss)"
    Start-Sleep -Seconds 60
}

while ((Get-Date) -lt $deadline) {
    Write-Host ""
    Write-Host "===== loop start: $(Get-Date -Format HH:mm:ss)"

    # Round 2: module tests
    Run-Guarded "pks-engine"   "cargo test --lib -p pks-engine -- --test-threads=2"
    Run-Guarded "pks-executor" "cargo test --lib -p pks-executor -- --test-threads=2"
    Run-Guarded "pks-graph"    "cargo test --lib -p pks-graph -- --test-threads=2"

    # Fuzz targets (each self-stops after max_total_time)
    # FIX 2026-08-28: cargo fuzz 需在 fuzz/ 目录用 nightly 跑；-c 指定 nightly 免依赖默认工具链
    # FIX 2026-08-28b: ASan 动态库缺失会 STATUS_DLL_NOT_FOUND——每次 fuzz 批次前自动从 VS 复制
    $asanSrc = 'C:/Program Files/Microsoft Visual Studio/18/Insiders/VC/Tools/MSVC/14.51.36231/bin/Hostx64/x64/clang_rt.asan_dynamic-x86_64.dll'
    $asanDst = 'D:/pks-cache/pks-db/target/x86_64-pc-windows-msvc/release/clang_rt.asan_dynamic-x86_64.dll'
    if ((Test-Path $asanSrc) -and -not (Test-Path $asanDst)) {
        Copy-Item $asanSrc $asanDst -Force
        Write-Host "asan dll deployed"
    }
    # 2026-08-29 护栏：nightly 08-27 起 sancov+MSVC 链接回归（LNK2001 段界标×4，
    # 挂靠与否无关，A/B 实证）。fuzz 批整体降级为 best-effort：失败不拖垮夜巡。
    # FIX 2026-08-31: 根因终于闭环——挂靠后根 release profile(lto=true/strip=true)
    # 渗入 fuzz 构建，fuzz/.cargo/config.toml [env] 钉子因 workspace target-dir
    # 统一化未生效；LTO 触发 nightly LLVM COMDAT 断言。修法=显式环境变量
    # 覆盖（CARGO_PROFILE_RELEASE_LTO=false），已实测 v3_scan_fuzz 15.8万 runs ✓
    $env:CARGO_PROFILE_RELEASE_LTO = "false"
    $env:CARGO_PROFILE_RELEASE_STRIP = "none"
    Run-Guarded "fuzz_dsqp_json"         "cd fuzz; cargo +nightly fuzz run dsqp_json_fuzz -- -max_total_time=180; cd .."
    Run-Guarded "fuzz_wal_decode"        "cd fuzz; cargo +nightly fuzz run wal_decode_fuzz -- -max_total_time=180; cd .."
    Run-Guarded "fuzz_pax_block"         "cd fuzz; cargo +nightly fuzz run pax_block_fuzz -- -max_total_time=180; cd .."
    Run-Guarded "fuzz_filter_parse"      "cd fuzz; cargo +nightly fuzz run filter_parse_fuzz -- -max_total_time=180; cd .."
    Run-Guarded "fuzz_compact_value"     "cd fuzz; cargo +nightly fuzz run compact_value_fuzz -- -max_total_time=180; cd .."
    Run-Guarded "fuzz_bitcask_record"    "cd fuzz; cargo +nightly fuzz run bitcask_record_fuzz -- -max_total_time=180; cd .."
    Run-Guarded "fuzz_operation_fromstr" "cd fuzz; cargo +nightly fuzz run operation_fromstr_fuzz -- -max_total_time=180; cd .."
    Run-Guarded "fuzz_v3_scan"           "cd fuzz; cargo +nightly fuzz run v3_scan_fuzz -- -max_total_time=180; cd .."
    Run-Guarded "fuzz_sql_parse"         "cd fuzz; cargo +nightly fuzz run sql_parse_fuzz -- -max_total_time=180; cd .."
    Run-Guarded "fuzz_sm9_key"           "cd fuzz; cargo +nightly fuzz run sm9_key_fuzz -- -max_total_time=180; cd .."
    Run-Guarded "fuzz_auth_parse"        "cd fuzz; cargo +nightly fuzz run auth_parse_fuzz -- -max_total_time=180; cd .."
    Run-Guarded "fuzz_distributed_parse" "cd fuzz; cargo +nightly fuzz run distributed_parse_fuzz -- -max_total_time=180; cd .."
    Run-Guarded "fuzz_vector_vec0"       "cd fuzz; cargo +nightly fuzz run vector_vec0_fuzz -- -max_total_time=180; cd .."
    Run-Guarded "fuzz_config_toml"       "cd fuzz; cargo +nightly fuzz run config_toml_fuzz -- -max_total_time=180; cd .."
    Run-Guarded "fuzz_bitcask_row"       "cd fuzz; cargo +nightly fuzz run bitcask_row_fuzz -- -max_total_time=180; cd .."
    Run-Guarded "fuzz_fulltext"          "cd fuzz; cargo +nightly fuzz run fulltext_tokenize_fuzz -- -max_total_time=180; cd .."
    Run-Guarded "fuzz_spatial_pksr"      "cd fuzz; cargo +nightly fuzz run spatial_pksr_fuzz -- -max_total_time=180; cd .."
    Run-Guarded "fuzz_graph_embedding"   "cd fuzz; cargo +nightly fuzz run graph_embedding_fuzz -- -max_total_time=180; cd .."
    Run-Guarded "fuzz_approx_cache"      "cd fuzz; cargo +nightly fuzz run approx_cache_fuzz -- -max_total_time=180; cd .."
    Run-Guarded "fuzz_pax_compress"      "cd fuzz; cargo +nightly fuzz run pax_compress_fuzz -- -max_total_time=180; cd .."
    Run-Guarded "fuzz_wal_codec"         "cd fuzz; cargo +nightly fuzz run wal_codec_fuzz -- -max_total_time=180; cd .."
    Run-Guarded "fuzz_secure_record"     "cd fuzz; cargo +nightly fuzz run secure_record_fuzz -- -max_total_time=180; cd .."
    Run-Guarded "fuzz_entity_schema"     "cd fuzz; cargo +nightly fuzz run entity_schema_fuzz -- -max_total_time=180; cd .."
    Run-Guarded "fuzz_vector_quant"      "cd fuzz; cargo +nightly fuzz run vector_quant_fuzz -- -max_total_time=180; cd .."
    Run-Guarded "fuzz_persist_codec"     "cd fuzz; cargo +nightly fuzz run persist_codec_fuzz -- -max_total_time=180; cd .."

    # 混沌：failpoint 故障注入测试（journal 7 + txn_journal 3，2026-08-28）
    Run-Guarded "failpoints_bitcask_journal" "cargo test -p pks-bitcask --features failpoints --test journal_failpoints_tests -- --test-threads=1"
    Run-Guarded "failpoints_txn_journal"      "cargo test -p pks-bitcask --features failpoints --lib failpoints_tests -- --test-threads=2"
    Run-Guarded "failpoints_wal_group"        "cargo test -p pks-storage --features failpoints --lib group_commit_failpoints -- --test-threads=1"

    # 属性测试：executor 谓词/聚合 + auth RBAC + pax 往返（2026-08-28；集成测试路径绕开 lib-test pre-existing 错误）
    Run-Guarded "proptest_compound_filter" "cargo test -p pks-executor --test compound_filter_proptest"
    Run-Guarded "proptest_aggregate"       "cargo test -p pks-executor --test aggregate_proptest"
    Run-Guarded "proptest_rbac"            "cargo test -p pks-auth --test rbac_proptest"
    Run-Guarded "proptest_pax_roundtrip"   "cargo test -p pks-storage --test pax_roundtrip_proptest"
    Run-Guarded "proptest_matview"         "cargo test -p pks-matview --test matview_consistency_proptest"
    Run-Guarded "proptest_journal_replay"  "cargo test -p pks-bitcask --test journal_replay_proptest"
    Run-Guarded "proptest_hlc"             "cargo test -p pks-distributed --features distributed --test hlc_proptest"
    Run-Guarded "proptest_rtree"           "cargo test -p pks-spatial --test rtree_proptest"
    Run-Guarded "proptest_approx_codec"    "cargo test -p pks-approx --test cache_codec_proptest"
    Run-Guarded "proptest_hlc2"            "cargo test -p pks-distributed --features distributed --test hlc_proptest"

    # Light benches
    # 发射前修复 2026-08-28：全 bench 补 manual-bench（required-features 门，缺了必拒）；
    # dispatch_performance_bench / bench_03_ai（autobenches=false 未注册）目标不存在，
    # 分别替换为 dsqp_benchmark / datafusion_benchmark
    Run-Guarded "bench_vector_hnsw"   "cargo bench --features manual-bench --bench vector_hnsw_bench"
    Run-Guarded "bench_pax"           "cargo bench --features manual-bench --bench pax_benchmark"
    Run-Guarded "bench_columnar_perf" "cargo bench --features manual-bench --bench columnar_perf_benchmark"
    Run-Guarded "bench_dsqp"          "cargo bench --features manual-bench --bench dsqp_benchmark"
    Run-Guarded "bench_datafusion"    "cargo bench --features manual-bench,sql-full --bench datafusion_benchmark"

    # TPC-H SF=0.5 only when enough time remains before deadline
    $minutesLeft = ($deadline - (Get-Date)).TotalMinutes
    # 防撞门（2026-08-28 用户提醒）：同事在跑 tpch_bench（如 SF=1000）时绝不并行
    # 发射自己的 TPC-H——同 target 目录文件锁会排队死等，且内存直接压爆。
    $tpchRunning = Get-Process | Where-Object { $_.ProcessName -like 'tpch_bench*' }
    if ($tpchRunning) {
        Write-Host "tpch skipped: colleague tpch_bench running (SF=1000?), do not collide"
    } elseif ($minutesLeft -gt 45) {
        # 发射前修复 2026-08-28：真 SF=0.5 口径 = TPCH_SF=50（默认 0.01 只是 6 千行冒烟档）；
        # tpch_bench required-features = manual-bench + sql-full。`$ 转义防止定义期展开
        Run-Guarded "tpch_sf05" "`$env:TPCH_SF='50'; cargo bench --features manual-bench,sql-full --bench tpch_bench -- --nocapture; Remove-Item Env:TPCH_SF"
    } else {
        Write-Host "tpch skipped, less than 45 min left"
    }

    # Heavy benches, memory gate 30GB
    $memNow = (Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory / 1MB
    if ($memNow -gt 30) {
        # 发射前修复 2026-08-28：comprehensive_benchmark / million_row_benchmark 目标
        # 全仓库不存在（历史改名遗留），删除该两腿；full_benchmark 补 manual-bench
        Run-Guarded "bench_full"          "cargo bench --features manual-bench --bench full_benchmark"
    } else {
        $showMem = [math]::Round($memNow, 1)
        Write-Host "mem $showMem GB under 30GB, skip heavy benches"
    }

    if ((Get-Date) -lt $deadline) {
        Write-Host "===== loop end, rest 5min: $(Get-Date -Format HH:mm:ss)"
        Start-Sleep -Seconds 300
    }
}

Write-Host "watch stopped at 18:00"
Stop-Transcript | Out-Null
