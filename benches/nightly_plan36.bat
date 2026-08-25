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
rem   看门狗：运行中可用内存(Available) < 3GB -> 只杀本基准（精确映像名）
rem   注意：lazy mmap 会把 free 压低而 Available 健康——熔断口径必须用
rem   Available（Win32_PerfFormattedData_PerfOS_Memory），不能用
rem   FreePhysicalMemory（plan36 S0 审计修正，误杀健康轮）。
rem   报告：benches\reports\tpch_report.md（跑完自动按档位归档副本）
rem ============================================================

set "SF_MULT=100"
set "BIN_NAME=tpch_bench-36e4bd306650d6fd.exe"
set "BIN=F:\datachain\pks-db\target-plan36\release\deps\%BIN_NAME%"
set "VBS=F:\datachain\pks-db\benches\nightly_plan36_launch.vbs"
set "GATELOG=F:\datachain\pks-db\benches\reports\nightly_plan36_gate.log"
set "RUNLOG=F:\datachain\pks-db\benches\reports\plan36_sf%SF_MULT%_run.log"

echo [%date% %time%] plan36 gate check SF_MULT=%SF_MULT% >> "%GATELOG%"

if not exist "%BIN%" (
  echo [X] 基准二进制不存在：%BIN%
  echo [%date% %time%] ABORT: binary missing >> "%GATELOG%"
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
if %FREE% LSS 36 (
  echo [X] 可用内存不足 36GB，为保护机器今晚不跑。
  echo [%date% %time%] ABORT: available=%FREE%GB below 36 >> "%GATELOG%"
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
%SystemRoot%\System32\timeout.exe /t 60 /nobreak >nul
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
if exist "F:\datachain\pks-db\benches\reports\tpch_report.md" copy /y "F:\datachain\pks-db\benches\reports\tpch_report.md" "F:\datachain\pks-db\benches\reports\plan36_sf%SF_MULT%_report.md" >nul
echo.
echo ==============================
echo plan36 基准结束（SF_MULT=%SF_MULT%）。
echo 报告：benches\reports\tpch_report.md（归档副本 plan36_sf%SF_MULT%_report.md）
echo 运行日志：%RUNLOG%
echo [%date% %time%] DONE >> "%GATELOG%"
pause
