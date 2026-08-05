@echo off
call "C:\Program Files\Microsoft Visual Studio\18\Insiders\VC\Auxiliary\Build\vcvars64.bat" >nul 2>&1
cd /d F:\datachain\pks-db
echo === START: default features release build ===
cargo build --release --bin pks-db 2>&1 | tail -3
echo === DEFAULT EXIT=%errorlevel% ===
for %%F in (D:\pks-cache\pks-db\target\release\pks-db.exe) do echo DEFAULT_SIZE=%%~zF bytes
echo.
echo === START: sql-full features release build ===
cargo build --release --bin pks-db --features sql-full 2>&1 | tail -3
echo === SQL-FULL EXIT=%errorlevel% ===
for %%F in (D:\pks-cache\pks-db\target\release\pks-db.exe) do echo SQL_FULL_SIZE=%%~zF bytes
