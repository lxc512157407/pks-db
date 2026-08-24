@echo off
chcp 65001 >nul
setlocal
title PKS-DB TPC-H 通宵循环基准（SF=0.5，跑到指定时刻）

rem ============================================================
rem  通宵循环基准：从发射起逐轮跑 tpch_bench（默认真 SF=0.5），
rem  直到指定结束时刻（默认 10:00），每轮报告自动归档。
rem   用法：nightly_loop.bat [结束小时(默认10)] [TPCH_SF(默认50)]
rem   二进制自动取 target\release\deps 下最新的 tpch_bench-*.exe
rem   门控：起跑前/每轮前 无同事构建(cargo/rustc) + 空闲内存>=36GB
rem   看门狗：运行中空闲内存 <3GB -> 熔断本轮（保机器）
rem   记录：nightly_loop_gate.log（总览）；每轮 main_sf05_run<N>_<时间>.log；
rem         每轮报告归档 reports\archive\tpch_report_run<N>_<时间>.md
rem ============================================================

set "END_HOUR=%1"
if "%END_HOUR%"=="" set "END_HOUR=10"
set "END_HOUR=0%END_HOUR%"
set "END_HOUR=%END_HOUR:~-2%"
set "SF=%2"
if "%SF%"=="" set "SF=50"

set "DEPS=D:\pks-cache\pks-db\target\release\deps"
set "REP=F:\datachain\pks-db\benches\reports"
set "GATELOG=%REP%\nightly_loop_gate.log"
set "VBS=F:\datachain\pks-db\benches\nightly_loop_launch.vbs"

echo [%date% %time%] ==== 通宵循环启动 END_HOUR=%END_HOUR% SF=%SF% ==== >> "%GATELOG%"

rem 自动发现最新 tpch_bench 二进制（按修改时间倒序取第一个）
set "BIN="
for /f "delims=" %%f in ('dir /b /o-d "%DEPS%\tpch_bench-*.exe" 2^>nul') do if not defined BIN set "BIN=%DEPS%\%%f"
if not defined BIN (
  echo [%date% %time%] ABORT: 未找到任何 tpch_bench 二进制 >> "%GATELOG%"
  exit /b 1
)
for %%I in ("%BIN%") do set "BIN_NAME=%%~nxI"
echo [%date% %time%] BIN=%BIN% >> "%GATELOG%"

rem 起跑门控：同事构建 / 已有基准进程
tasklist | findstr /I "cargo rustc" >nul 2>&1
if not errorlevel 1 (
  echo [%date% %time%] ABORT: 同事构建在场，避让不跑 >> "%GATELOG%"
  exit /b 1
)
tasklist | findstr /I "tpch_bench" >nul 2>&1
if not errorlevel 1 (
  echo [%date% %time%] ABORT: 已有基准进程在跑 >> "%GATELOG%"
  exit /b 1
)

set RUN=1
:loop
for /f "tokens=1 delims=:" %%h in ("%time: =0%") do set NOW_H=%%h
if %NOW_H% GEQ %END_HOUR% (
  echo [%date% %time%] 到达结束时刻 %END_HOUR%:00，循环收工。已跑 %RUN% 轮 >> "%GATELOG%"
  goto done
)

rem 每轮前门控：空闲内存 >=36GB + 无同事构建
for /f %%a in ('powershell -NoProfile -Command "[math]::Floor((Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory/1MB)"') do set FREE=%%a
set FREEP=0%FREE%
set FREEP=%FREEP:~-2%
if %FREEP% LSS 36 (
  echo [%date% %time%] ABORT: 空闲内存 %FREE%GB 不足 36GB，停止后续轮次 >> "%GATELOG%"
  goto done
)
tasklist | findstr /I "cargo rustc" >nul 2>&1
if not errorlevel 1 (
  echo [%date% %time%] ABORT: 同事构建出现，停止后续轮次 >> "%GATELOG%"
  goto done
)

set STAMP=%date:~0,4%%date:~5,2%%date:~8,2%_%time:~0,2%%time:~3,2%
set STAMP=%STAMP: =0%
set RUNLOG=%REP%\main_sf05_run%RUN%_%STAMP%.log

> "%VBS%" echo Set sh = CreateObject("WScript.Shell")
>> "%VBS%" echo sh.Environment("PROCESS")("TPCH_SF") = "%SF%"
>> "%VBS%" echo sh.CurrentDirectory = "F:\datachain\pks-db"
>> "%VBS%" echo sh.Run "cmd /c %BIN% > %RUNLOG% 2>&1", 0, False

wscript.exe "%VBS%"
echo [%date% %time%] LAUNCH round=%RUN% free=%FREE%GB log=%RUNLOG% >> "%GATELOG%"

rem 看门狗：每60s轮询；进程消失=本轮结束；free<3GB 熔断
:watch
%SystemRoot%\System32\timeout.exe /t 60 /nobreak >nul
tasklist | findstr /I "tpch_bench" >nul 2>&1
if errorlevel 1 goto round_done
for /f %%a in ('powershell -NoProfile -Command "[math]::Floor((Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory/1MB)"') do set FREE=%%a
set FREEP=0%FREE%
set FREEP=%FREEP:~-2%
if %FREEP% LSS 03 (
  echo [%date% %time%] KILL: 空闲内存 %FREE%GB 触及 3GB 熔断线，终止本轮 >> "%GATELOG%"
  taskkill /IM "%BIN_NAME%" /F >nul 2>&1
)
goto watch

:round_done
if not exist "%REP%\archive" mkdir "%REP%\archive"
if exist "%REP%\tpch_report.md" copy /y "%REP%\tpch_report.md" "%REP%\archive\tpch_report_run%RUN%_%STAMP%.md" >nul 2>&1
echo [%date% %time%] round %RUN% done（报告已归档） >> "%GATELOG%"
set /a RUN+=1
goto loop

:done
echo [%date% %time%] ==== 通宵循环结束 ==== >> "%GATELOG%"
echo.
echo 循环结束。总览日志：benches\reports\nightly_loop_gate.log
pause
