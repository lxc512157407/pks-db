# testhub instance starter (plan42: pinned binary + dedicated data dir + port 3947).
# NOTE: keep this file ASCII-only. powershell.exe misreads UTF-8-without-BOM Chinese
# comments as GBK, which silently broke the $env: line below (2026-09-06 incident:
# instance died with "PKS_SERVER_API_KEY is required").
# Key is READ from F:/datachain/testhub-data/api_key.txt (matches backup.sh pattern;
# no secrets hardcoded in repo — 2026-09-07 hygiene pass before git add).
# Preferred lifecycle tool is now benches/testhub_backup.sh (stop/copy/start/verify).
# 2026-09-04: pinned binary MOVED out of target\release — running the target copy
# held a file lock that broke every `cargo build --release` with os error 5.
# Copy source: D:\pks-cache\pks-db\target\release\pks-db.exe -> testhub-data\bin\
$env:PKS_SERVER_API_KEY = (Get-Content 'F:/datachain/testhub-data/api_key.txt' -Raw).Trim()
& 'F:\datachain\testhub-data\bin\pks-db.exe' --server 192.168.4.102:3947 --data-dir F:/datachain/testhub-data
