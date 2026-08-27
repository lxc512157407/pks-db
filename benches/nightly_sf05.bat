@echo off
rem ============================================================
rem  [DEPRECATED 2026-08-27] 本脚本已废弃，请用 nightly_plan36.bat
rem   理由：
rem   1. 固定指向旧哈希二进制 tpch_bench-3c458ef75bf52b6e.exe（plan36
rem      前产物），不含 dataset 物化 / lazy 开库 / 溢写池口径；
rem   2. 数据集为旧 v2 盘格式——20260827 循环轮交叉验证证实该格式有
rem      ~20s 全列解压地板（见 plan33 门#4 归因 + plan36 §10.3），数字失真；
rem   3. 引用的 nightly_launch.vbs 已删除，双击无法启动。
rem   替代：nightly_plan36.bat SF_MULT（50/100/300/500 爬梯）。
rem ============================================================

@echo off
chcp 65001 >nul
setlocal
title PKS-DB TPC-H SF=0.5 一键夜间基准

rem ============================================================
rem  一键夜间基准（自门控 + 看门狗，睡觉前双击即可）
rem   门控 1：同事构建（cargo/rustc）在场 -> 自动放弃不跑
rem   门控 2：任何 tpch_bench 在跑（含同事的）-> 自动放弃
rem   门控 3：空闲内存 < 36GB -> 自动放弃
rem   看门狗：运行中空闲内存 < 3GB -> 只杀本基准（按精确映像名）
rem   注意：可锁屏；电源计划必须设为"从不睡眠"，屏幕可关
rem   报告：benches\reports\tpch_report.md（每晚覆盖，重要数据记得归档）
rem ============================================================

set "BIN_NAME=tpch_bench-3c458ef75bf52b6e.exe"
set "BIN=D:\pks-cache\pks-db\target\release\deps\%BIN_NAME%"
set "VBS=F:\datachain\pks-db\benches\nightly_launch.vbs"
set "GATELOG=F:\datachain\pks-db\benches\reports\nightly_gate.log"

echo [%date% %time%] gate check >> "%GATELOG%"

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

for /f %%a in ('powershell -NoProfile -Command "[math]::Floor((Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory/1MB)"') do set FREE=%%a
echo 当前空闲内存：%FREE% GB
if %FREE% LSS 36 (
  echo [X] 空闲内存不足 36GB，为保护机器今晚不跑。
  echo [%date% %time%] ABORT: free=%FREE%GB below 36 >> "%GATELOG%"
  pause
  exit /b 1
)

rem ---------------- 全部门控通过，发射 ----------------
> "%VBS%" echo Set sh = CreateObject("WScript.Shell")
>> "%VBS%" echo sh.Environment("PROCESS")("TPCH_SF") = "50"
>> "%VBS%" echo sh.CurrentDirectory = "F:\datachain\pks-db"
>> "%VBS%" echo sh.Run "cmd /c %BIN% > F:\datachain\pks-db\benches\reports\main_sf05_run.log 2>&1", 0, False

wscript.exe "%VBS%"
echo [%date% %time%] LAUNCHED free=%FREE%GB >> "%GATELOG%"
echo.
echo [OK] 已发射！预计约 1 小时（加载约 50 分钟 + 查询 10~15 分钟）。
echo      这个窗口保持开着当看门狗（可最小化、可锁屏；别关它、别让系统睡眠）。
echo      报告产出：benches\reports\tpch_report.md
echo.

:watch
%SystemRoot%\System32\timeout.exe /t 60 /nobreak >nul
tasklist | findstr /I "%BIN_NAME%" >nul 2>&1
if errorlevel 1 goto done
for /f %%a in ('powershell -NoProfile -Command "[math]::Floor((Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory/1MB)"') do set FREE=%%a
if %FREE% LSS 3 (
  echo [!] 空闲内存 %FREE%GB 触及 3GB 熔断线，终止本基准保机器。
  echo [%date% %time%] KILL: circuit breaker free=%FREE%GB >> "%GATELOG%"
  taskkill /IM "%BIN_NAME%" /F >nul 2>&1
  goto done
)
goto watch

:done
echo.
echo ==============================
echo 基准结束。报告：benches\reports\tpch_report.md
echo 运行日志：benches\reports\main_sf05_run.log
echo [%date% %time%] DONE >> "%GATELOG%"
pause
