@echo off
call "C:\Program Files\Microsoft Visual Studio\18\Insiders\VC\Auxiliary\Build\vcvars64.bat" >nul 2>&1
cd /d F:\datachain\pks-db
cargo build --release --features "sql-full gpu distributed" --bin pks-db --message-format=short 2>&1
echo ===BUILD_EXIT=%errorlevel%===
