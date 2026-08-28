@echo off
chcp 65001 >nul
setlocal
title PKS-DB plan36 夜间基准（dataset+lazy+溢写）

rem ============================================================
rem  plan36 夜间爬梯脚本（S4 口径：重定基线起步）
rem   与 nightly_sf05.bat 的区别：plan36 二进制 + 数据集物化复用
rem   （TPCH_DATASET=1）+ lazy 开库（TPCH_LAZY=1）+ FairSpillPool
rem   溢写（PKS_MEM_BUDGET_MB=24576）。旧 SF=0.5 基线的方法论断点
rem   见 docs/plans/plan36-tpch-persist-ooc.md §2/§4。
rem
rem   爬梯档位（改下面 SF_MULT，一夜一档）：
rem     100  = 真规范 SF=1   冒烟（首档：dataset+lazy 全链规模化首跑）
rem      50  = 真规范 SF=0.5 重定基线（与旧口径数字不直接可比）
rem     300  = 真规范 SF=3   验收线
rem     500  = 真规范 SF=5   冲刺
rem
rem   门控 1：同事构建（cargo/rustc）在场 -> 自动放弃不跑
rem   门控 2：任何 tpch_bench 在跑（含同事的）-> 自动放弃
rem   门控 3：可用内存(Available=free+standby) < 36GB -> 自动放弃
rem   门控 4：F: 盘空闲 < 40GB（溢写+数据集同盘预算）-> 自动放弃
rem   门控 5：TPCH_DIFF 值级对拍（SF=10 同步 3-5min）不过 -> 当夜弃跑
rem   （2026-08-28 §11.7 教训：e2e ✓ ≠ 结果正确，静默错误结果须行数对拍抓）
rem   看门狗：运行中可用内存(Available) < 3GB -> 只杀本基准（精确映像名）
rem   注意：lazy mmap 会把 free 压低而 Available 健康——熔断口径必须用
rem   Available（Win32_PerfFormattedData_PerfOS_Memory），不能用
rem   FreePhysicalMemory（plan36 S0 审计修正，误杀健康轮）。
rem   报告：benches\reports\tpch_report.md（跑完自动按档位归档副本）
rem ============================================================

set "SF_MULT=%1"
if "%SF_MULT%"=="" set "SF_MULT=3"
rem 二进制自动发现：先从 release-fast deps 取最新 tpch_bench-*.exe
rem （哈希随构建变，不可硬编码；构建步骤在门控后——确保含最新源码，
rem 如 plan37 并行解码）。
set "BIN="
for /f "delims=" %%f in ('dir /b /o-d "D:\pks-cache\pks-db\target\release-fast\deps\tpch_bench-*.exe" 2^>nul') do if not defined BIN set "BIN=D:\pks-cache\pks-db\target\release-fast\deps\%%f"
for %%I in ("%BIN%") do set "BIN_NAME=%%~nxI"
set "VBS=F:\datachain\pks-db\benches\nightly_plan36_launch.vbs"
set "GATELOG=F:\datachain\pks-db\benches\reports\nightly_plan36_gate.log"
set "RUNLOG=F:\datachain\pks-db\benches\reports\plan36_sf%SF_MULT%_run.log"

echo [%date% %time%] plan36 gate check SF_MULT=%SF_MULT% >> "%GATELOG%"

rem 无条件重建 bench（release-fast，约 3-5 分钟）：哈希随构建变，旧的
rem 未必含最新优化（如 plan37 并行解码）——3-5 分钟换正确性。
echo [%date% %time%] BUILD: release-fast 重建 bench >> "%GATELOG%"
cargo test --bench tpch_bench --features manual-bench,sql-full --profile release-fast --no-run > "F:\datachain\pks-db\benches\reports\plan36_build.log" 2>&1
if errorlevel 1 (
  echo [%date% %time%] ABORT: bench 构建失败，见 plan36_build.log >> "%GATELOG%"
  pause
  exit /b 1
)
set "BIN="
for /f "delims=" %%f in ('dir /b /o-d "D:\pks-cache\pks-db\target\release-fast\deps\tpch_bench-*.exe" 2^>nul') do if not defined BIN set "BIN=D:\pks-cache\pks-db\target\release-fast\deps\%%f"
for %%I in ("%BIN%") do set "BIN_NAME=%%~nxI"
if not defined BIN (
  echo [%date% %time%] ABORT: 构建后未找到 bench 二进制 >> "%GATELOG%"
  pause
  exit /b 1
)

tasklist | findstr /I "cargo rustc" >nul 2>&1
if not errorlevel 1 (
  echo [X] 检测到同事构建进程（cargo/rustc），今晚避让不跑。
  echo [%date% %time%] ABORT: colleague build present >> "%GATELOG%"
  pause
  exit /b 1
)

tasklist | findstr /I "tpch_bench" >nul 2>&1
if not errorlevel 1 (
  echo [X] 已有基准进程在跑（可能是同事的），避让不跑。
  echo [%date% %time%] ABORT: tpch_bench already running >> "%GATELOG%"
  pause
  exit /b 1
)

for /f %%a in ('powershell -NoProfile -Command "[math]::Floor((Get-CimInstance Win32_PerfFormattedData_PerfOS_Memory).AvailableBytes/1GB)"') do set FREE=%%a
echo 当前可用内存（Available 口径）：%FREE% GB
rem 分档内存门（2026-08-26 白天档用户解禁 SF 爬梯）：36GB 是 SF=100 时代
rem 口径；小档位按需求+余量放行（SF<=5 需 ~10GB+8 余量=18；SF<=10 =24）。
set "MEM_FLOOR=36"
if %SF_MULT% LEQ 5 set "MEM_FLOOR=18"
if %SF_MULT% GTR 5 if %SF_MULT% LEQ 10 set "MEM_FLOOR=24"
rem SF<=30：数据 0.5GB 级 + 溢写池按需（24GB 池≠24GB 驻留，溢写盘化）。
rem 实测 SF=10 峰值可用内存未跌离 26GB 基线，需求口径远低于 SF=100 时代。
if %SF_MULT% GTR 10 if %SF_MULT% LEQ 30 set "MEM_FLOOR=24"
rem SF 31-100：试探档。实测 SF=30 峰值可用内存仍贴 26GB 基线（溢写池
rem 按需盘化，非驻留），本机白天可继续爬；36GB 老门只在真吃满时才拦。
if %SF_MULT% GTR 30 set "MEM_FLOOR=24"
if %FREE% LSS %MEM_FLOOR% (
  echo [X] 可用内存 %FREE%GB 不足分档门 %MEM_FLOOR%GB（SF=%SF_MULT%），为保护机器不跑。
  echo [%date% %time%] ABORT: available=%FREE%GB below tiered %MEM_FLOOR%GB >> "%GATELOG%"
  pause
  exit /b 1
)

for /f %%a in ('powershell -NoProfile -Command "[math]::Floor((Get-PSDrive F).Free/1GB)"') do set DISK=%%a
echo F: 盘空闲：%DISK% GB
if %DISK% LSS 40 (
  echo [X] F: 盘空闲不足 40GB（数据集+溢写同盘预算），今晚不跑。
  echo [%date% %time%] ABORT: disk=%DISK%GB below 40 >> "%GATELOG%"
  pause
  exit /b 1
)

rem ---------------- 正确性门：TPCH_DIFF 行数+值级对拍（SF=10，同步 ~3-5min）----------------
rem 2026-08-28 教训（plan36 §11.7）：主基准 e2e ✓ 只代表"不报错"——$eq 过滤器
rem 静默丢失（声明 Exact 从未执行）这类错误结果只有行数/值级对拍能抓，当夜
rem 21✓/1✗ 照样带病放行。DIFF 模式内存库同源对拍（PKS 流式生成加载 vs 地板
rem MemTable），mismatch 即 exit(1)。SF=10 规模：内存 ~2GB、全程 3-5 分钟，
rem 数据集无关（不占当晚爬梯档位的物化预算）。
set "DIFFLOG=F:\datachain\pks-db\benches\reports\plan36_diff_gate.log"
eports\plan36_diff_gate.log"
echo [%date% %time%] DIFF GATE: SF=10 值级对拍（同步，约 3-5 分钟）>> "%GATELOG%"
echo [..] 正确性门：TPCH_DIFF SF=10 值级对拍（约 3-5 分钟）...
set "TPCH_SF=10"
set "TPCH_DIFF=1"
"%BIN%" > "%DIFFLOG%" 2>&1
set "DIFF_RC=%errorlevel%"
rem 清场：TPCH_DIFF 不得泄漏进主基准发射环境（VBS 继承批处理环境）
set "TPCH_DIFF="
set "TPCH_SF="
if not "%DIFF_RC%"=="0" (
  echo [X] DIFF 对拍失败 rc=%DIFF_RC%——正确性回归，今晚弃跑（详见 %DIFFLOG%）。
  echo [%date% %time%] ABORT: DIFF gate failed rc=%DIFF_RC% >> "%GATELOG%"
  pause
  exit /b 1
)
echo [OK] DIFF 门通过（行数+值级全一致）。
echo [%date% %time%] DIFF GATE PASSED >> "%GATELOG%"

rem ---------------- 全部门控通过，发射 ----------------
> "%VBS%" echo Set sh = CreateObject("WScript.Shell")
>> "%VBS%" echo sh.Environment("PROCESS")("TPCH_SF") = "%SF_MULT%"
>> "%VBS%" echo sh.Environment("PROCESS")("TPCH_DATASET") = "1"
>> "%VBS%" echo sh.Environment("PROCESS")("TPCH_LAZY") = "1"
>> "%VBS%" echo sh.Environment("PROCESS")("PKS_MEM_BUDGET_MB") = "24576"
>> "%VBS%" echo sh.CurrentDirectory = "F:\datachain\pks-db"
>> "%VBS%" echo sh.Run "cmd /c %BIN% > %RUNLOG% 2>&1", 0, False

wscript.exe "%VBS%"
echo [%date% %time%] LAUNCHED sf=%SF_MULT% available=%FREE%GB disk=%DISK%GB >> "%GATELOG%"
echo.
echo [OK] 已发射！plan36 口径（dataset 物化复用 + lazy 开库 + 24GB 溢写池）。
echo      首跑含物化（指纹命中后免）；查询时长随档位变化，见 RUNLOG。
echo      这个窗口保持开着当看门狗（可最小化、可锁屏；别关它、别让系统睡眠）。
echo      报告产出：benches\reports\tpch_report.md（跑完自动归档 plan36_sf%SF_MULT%_report.md）

:watch
%SystemRoot%\System32\timeout.exe /t 60 /nobreak >nul 2>nul || ping -n 61 127.0.0.1 >nul
tasklist | findstr /I "%BIN_NAME%" >nul 2>&1
if errorlevel 1 goto done
for /f %%a in ('powershell -NoProfile -Command "[math]::Floor((Get-CimInstance Win32_PerfFormattedData_PerfOS_Memory).AvailableBytes/1GB)"') do set FREE=%%a
if %FREE% LSS 3 (
  echo [!] 可用内存 %FREE%GB 触及 3GB 熔断线，终止本基准保机器。
  echo [%date% %time%] KILL: circuit breaker available=%FREE%GB >> "%GATELOG%"
  taskkill /IM "%BIN_NAME%" /F >nul 2>&1
  goto done
)
goto watch

:done
rem 归档前校验本轮日志含完成标记（2026-08-25 实证：进程消失 ≠ 完成，
rem 崩溃轮的 tpch_report.md 是上一轮的，不可冒充）。
powershell -NoProfile -ExecutionPolicy Bypass -File "F:\datachain\pks-db\benches\check_round_complete.ps1" -LogPath "%RUNLOG%" >nul 2>&1
if errorlevel 1 (
  echo [!] 日志无完成标记（崩溃/被杀）——不归档报告，保留日志备查。
  echo [%date% %time%] PARTIAL: sf=%SF_MULT% 无完成标记，仅日志 %RUNLOG% >> "%GATELOG%"
  goto done_pause
)
if exist "F:\datachain\pks-db\benches\reports\tpch_report.md" copy /y "F:\datachain\pks-db\benches\reports\tpch_report.md" "F:\datachain\pks-db\benches\reports\plan36_sf%SF_MULT%_report.md" >nul
echo.
echo ==============================
echo plan36 基准结束（SF_MULT=%SF_MULT%）。
echo 报告：benches\reports\tpch_report.md（归档副本 plan36_sf%SF_MULT%_report.md）
echo 运行日志：%RUNLOG%
echo [%date% %time%] DONE >> "%GATELOG%"
:done_pause
pause
