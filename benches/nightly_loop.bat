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
rem   看门狗：运行中可用内存(Available=free+standby, WMI PerfOS_Memory 口径) <3GB -> 熔断本轮（保机器）
rem   注意：不用 FreePhysicalMemory——它不含 standby(page cache)，mmap 重负载下
rem         free 趴低位而机器健康，会误杀健康轮（plan36 S0 修正）
rem   记录：nightly_loop_gate.log（总览）；每轮 main_sf05_run<N>_<时间>.log；
rem         每轮报告归档 reports\archive\tpch_report_run<N>_<时间>.md
rem   ⚠ [2026-08-27] 不传第 3 参数 = 默认老 v2 数据集 benches\tpch_data\50：
rem      循环轮交叉验证证实该格式有 ~20s 全列解压地板（plan33 门#4 归因 +
rem      plan36 §10.3），数字失真。性能口径一律传 benches\tpch_data_v4d\50。
rem ============================================================

set "END_HOUR=%1"
if "%END_HOUR%"=="" set "END_HOUR=10"
set "END_HOUR=0%END_HOUR%"
set "END_HOUR=%END_HOUR:~-2%"
set "SF=%2"
if "%SF%"=="" set "SF=50"
rem plan36 §10.5 夜班：可选第 3 参数 = 数据目录（透传 TPCH_DATA_DIR；不传 = 老数据集）
set "DATA_DIR=%3"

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

rem ==== plan33 B#4 一次性 recluster 轮（flag 存在才执行，子过程在文件末）====
rem 触发文件：benches\reports\run_plan33_recluster_once.flag（成功后自删，只跑一次）
if exist "%REP%\run_plan33_recluster_once.flag" call :plan33_recluster_once

set RUN=1
:loop
rem 收工窗口=早上 10~11 点（END_HOUR 起一小时间内）。不能简单 NOW>=END 数值比较：
rem 傍晚启动（18~23 点）会被立即误判收工（2026-08-25 两次实证：19:35/20:10）。
rem 12~23 点=晚间轮次继续跑；00~09=夜轮继续；10~11=过窗收工。
for /f "tokens=1 delims=:" %%h in ("%time: =0%") do set NOW_H=%%h
set NOW_HP=0%NOW_H%
set NOW_HP=%NOW_HP:~-2%
if %NOW_HP% GEQ %END_HOUR% if %NOW_HP% LEQ 11 (
  echo [%date% %time%] 到达结束时刻 %END_HOUR%:00，循环收工。已跑 %RUN% 轮 >> "%GATELOG%"
  goto done
)

rem 每轮前门控：可用内存(Available 口径, 含 standby) >=28GB + 无同事构建
rem （2026-08-25 用户授权白天起跑，轮门 36→28：SF=0.5 峰值 ~20GB + 8GB 余量；
rem   看门狗 3GB 熔断不变，机器保护不受影响）
for /f %%a in ('powershell -NoProfile -Command "[math]::Floor((Get-CimInstance Win32_PerfFormattedData_PerfOS_Memory).AvailableBytes/1GB)"') do set FREE=%%a
set FREEP=0%FREE%
set FREEP=%FREEP:~-2%
if %FREEP% LSS 28 (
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
if not "%DATA_DIR%"=="" >> "%VBS%" echo sh.Environment("PROCESS")("TPCH_DATA_DIR") = "%DATA_DIR%"
>> "%VBS%" echo sh.Run "cmd /c %BIN% > %RUNLOG% 2>&1", 0, False

wscript.exe "%VBS%"
echo [%date% %time%] LAUNCH round=%RUN% free=%FREE%GB log=%RUNLOG% >> "%GATELOG%"

rem 看门狗：每60s轮询；进程消失=本轮结束；可用内存(Available) <3GB 熔断
:watch
%SystemRoot%\System32\timeout.exe /t 60 /nobreak >nul 2>nul || ping -n 61 127.0.0.1 >nul
tasklist | findstr /I "tpch_bench" >nul 2>&1
if errorlevel 1 goto round_done
for /f %%a in ('powershell -NoProfile -Command "[math]::Floor((Get-CimInstance Win32_PerfFormattedData_PerfOS_Memory).AvailableBytes/1GB)"') do set FREE=%%a
set FREEP=0%FREE%
set FREEP=%FREEP:~-2%
if %FREEP% LSS 03 (
  echo [%date% %time%] KILL: 空闲内存 %FREE%GB 触及 3GB 熔断线，终止本轮 >> "%GATELOG%"
  taskkill /IM "%BIN_NAME%" /F >nul 2>&1
)
goto watch

:round_done
rem 归档防误判（2026-08-25 实证：run3 仅存活 1min 即崩，但归档的是上一轮
rem 完整报告——bench 开跑时不删旧 tpch_report.md，进程消失≠本轮完成）。
rem 校验本轮日志含完成标记（check_round_complete.ps1，码点构造防代码页转码）；
rem 崩溃/被杀的轮归档日志为 _partial 且不搬运报告（旧报告不冒充本轮结果）。
if not exist "%REP%\archive" mkdir "%REP%\archive"
powershell -NoProfile -ExecutionPolicy Bypass -File "%REP%\..\check_round_complete.ps1" -LogPath "%REP%\main_sf05_run%RUN%_*.log" >nul 2>&1
if errorlevel 1 (
  if exist "%RUNLOG%" copy /y "%RUNLOG%" "%REP%\archive\tpch_partial_run%RUN%_%STAMP%.log" >nul 2>&1
  echo [%date% %time%] round %RUN% PARTIAL：日志无完成标记（崩溃/被杀），仅归档日志不归档报告 >> "%GATELOG%"
) else (
  if exist "%REP%\tpch_report.md" copy /y "%REP%\tpch_report.md" "%REP%\archive\tpch_report_run%RUN%_%STAMP%.md" >nul 2>&1
  echo [%date% %time%] round %RUN% done（报告已归档） >> "%GATELOG%"
)
set /a RUN+=1
goto loop

:done
echo [%date% %time%] ==== 通宵循环结束 ==== >> "%GATELOG%"
echo.
echo 循环结束。总览日志：benches\reports\nightly_loop_gate.log
pause
exit /b 0

rem ==================== plan33 B#4：一次性 recluster 轮（子过程） ====================
rem 触发：benches\reports\run_plan33_recluster_once.flag 存在（干净跑完自删）
rem 口径：TPCH_SF=%SF% + TPCH_RECLUSTER=1 + TPCH_DATASET=off（load 后 lineitem 按
rem       l_orderkey、orders 按 o_orderkey 重排再跑 22 查），profile=release-fast
rem       ——与已归档的 A 轮 baseline（tpch_report_A_baseline_sf05.md）同档，A/B 可比。
rem       TPCH_DATASET=off 必须：plan36 后数据集模式默认开，而 bench 的 recluster
rem       有 !dataset_mode 守卫（按序生成天然聚类，物化路径免键索引税）——2026-08-25
rem       首跑漏设此变量，重排被静默跳过，归档了一份数据集模式报告冒充 B 轮。
rem       先重建 bench：当前源码含受界 recluster + U64 修复（旧二进制跑 v1
rem       整表物化会再次压死机器，不可用）。
rem 门控：无同事构建 / cargo 在 PATH；失败只记日志不跑，flag 保留明晚再试。
rem 看门狗：与主循环一致（Available<3GB 熔断，按精确映像名杀）；被熔断的轮
rem       报告归档为 _partial 且 flag 保留（明晚重试），干净轮才删 flag。

:plan33_recluster_once
set "RC_DEPS=D:\pks-cache\pks-db\target\release-fast\deps"
set "RC_LOG=%REP%\main_sf05_recluster.log"
set "RC_BUILDLOG=%REP%\recluster_build.log"
set "RC_KILLED="
set CARGO_BUILD_JOBS=4

where cargo >nul 2>&1
if errorlevel 1 (
  echo [%date% %time%] RECLUSTER-SKIP: cargo 不在 PATH >> "%GATELOG%"
  goto :eof
)
tasklist | findstr /I "cargo rustc" >nul 2>&1
if not errorlevel 1 (
  echo [%date% %time%] RECLUSTER-SKIP: 同事构建在场，明晚再试 >> "%GATELOG%"
  goto :eof
)

echo [%date% %time%] RECLUSTER-BUILD: release-fast 编译 bench（约 5 分钟） >> "%GATELOG%"
cargo test --bench tpch_bench --features manual-bench,sql-full --profile release-fast --no-run > "%RC_BUILDLOG%" 2>&1
if errorlevel 1 (
  echo [%date% %time%] RECLUSTER-SKIP: 编译失败，见 recluster_build.log，明晚再试 >> "%GATELOG%"
  goto :eof
)

set "RC_BIN="
for /f "delims=" %%f in ('dir /b /o-d "%RC_DEPS%\tpch_bench-*.exe" 2^>nul') do if not defined RC_BIN set "RC_BIN=%RC_DEPS%\%%f"
if not defined RC_BIN (
  echo [%date% %time%] RECLUSTER-SKIP: release-fast deps 未找到 bench 二进制 >> "%GATELOG%"
  goto :eof
)
for %%I in ("%RC_BIN%") do set "RC_BIN_NAME=%%~nxI"
echo [%date% %time%] RECLUSTER-LAUNCH bin=%RC_BIN_NAME% >> "%GATELOG%"

> "%VBS%" echo Set sh = CreateObject("WScript.Shell")
>> "%VBS%" echo sh.Environment("PROCESS")("TPCH_SF") = "%SF%"
>> "%VBS%" echo sh.Environment("PROCESS")("TPCH_RECLUSTER") = "1"
>> "%VBS%" echo sh.Environment("PROCESS")("TPCH_DATASET") = "off"
>> "%VBS%" echo sh.CurrentDirectory = "F:\datachain\pks-db"
>> "%VBS%" echo sh.Run "cmd /c %RC_BIN% > %RC_LOG% 2>&1", 0, False
wscript.exe "%VBS%"

:rc_watch
%SystemRoot%\System32\timeout.exe /t 60 /nobreak >nul 2>nul || ping -n 61 127.0.0.1 >nul
tasklist | findstr /I "tpch_bench" >nul 2>&1
if errorlevel 1 goto :rc_round_done
for /f %%a in ('powershell -NoProfile -Command "[math]::Floor((Get-CimInstance Win32_PerfFormattedData_PerfOS_Memory).AvailableBytes/1GB)"') do set FREE=%%a
set FREEP=0%FREE%
set FREEP=%FREEP:~-2%
if %FREEP% LSS 03 (
  echo [%date% %time%] RECLUSTER-KILL: 可用内存 %FREE%GB 触熔断，终止 recluster 轮 >> "%GATELOG%"
  taskkill /IM "%RC_BIN_NAME%" /F >nul 2>&1
  set RC_KILLED=1
  goto :rc_round_done
)
goto :rc_watch

:rc_round_done
rem 与主循环 round_done 同防误判：进程消失≠完成，须日志含完成标记。
rem 被 KILL 或崩溃（无标记）一律按 partial 处理：只归档日志，flag 保留。
if not exist "%REP%\archive" mkdir "%REP%\archive"
powershell -NoProfile -ExecutionPolicy Bypass -File "%REP%\..\check_round_complete.ps1" -LogPath "%RC_LOG%" >nul 2>&1
if errorlevel 1 (
  if exist "%RC_LOG%" copy /y "%RC_LOG%" "%REP%\archive\tpch_partial_B_recluster.log" >nul 2>&1
  echo [%date% %time%] RECLUSTER-PARTIAL：日志无完成标记（崩溃/被杀），仅归档日志，flag 保留明晚重试 >> "%GATELOG%"
) else (
  if exist "%REP%\archive\tpch_report_B_recluster_sf05.md" del /q "%REP%\archive\tpch_report_B_recluster_sf05.md"
  if exist "%REP%\tpch_report.md" copy /y "%REP%\tpch_report.md" "%REP%\archive\tpch_report_B_recluster_sf05.md" >nul
  del /q "%REP%\run_plan33_recluster_once.flag" >nul 2>&1
  echo [%date% %time%] RECLUSTER-DONE（报告已归档 tpch_report_B_recluster_sf05.md，flag 已删） >> "%GATELOG%"
)
goto :eof
