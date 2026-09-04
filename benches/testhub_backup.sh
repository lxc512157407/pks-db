#!/usr/bin/env bash
# testhub weekly cold-backup drill (plan42 §12.3 / P5e, 2026-09-06)
# Flow: stop instance (by port owner) -> copy data dir to another disk -> restart -> verify.
#
# Why cold copy instead of engine DSQP backup (findings, pinned binary 0.9.2):
#   1) operation:"backup" goes through build_request_legacy which drops meta.why
#      -> intent gate always rejects with META_WHY_REQUIRED (crates/pks-mcp/src/server/tools.rs).
#   2) operation:"actuate"+action:"backup" requires admin_enabled=true, but
#      run_server_mode never reads data_dir/pks.toml (only the --compute-node branch does)
#      -> admin channel permanently disabled on server mode (src/main.rs:243).
#   3) backup_path forbids absolute paths / drive prefixes (PROTO-002, attack_vector_tests.rs)
#      -> "backup to another disk" is impossible via protocol by design.
# Engine .pksb backup/restore chain is already dogfooded nightly by tests/restore_drill_tests.rs
# (plan41 S3), so off-box data safety here uses a version-independent cold copy.
#
# Usage: bash benches/testhub_backup.sh [dest_root]     (default G:/pks-testhub-backup)
# Cadence: weekly (manual or scheduler); also run before risky engine upgrades.
set -uo pipefail

ADDR=192.168.4.102:3947
DATA_DIR=F:/datachain/testhub-data
KEY_FILE=$DATA_DIR/api_key.txt
EXE=/d/pks-cache/pks-db/target/release/pks-db.exe
DEST_ROOT=${1:-G:/pks-testhub-backup}
KEEP=8   # weekly -> keep ~2 months of copies

ts=$(date +%Y%m%d-%H%M)
dest="$DEST_ROOT/weekly-$ts"
key=$(cat "$KEY_FILE" 2>/dev/null)
if [ -z "$key" ] || [ ! -x "$EXE" ]; then
  echo "[testhub-backup] FATAL: missing api_key.txt or pinned binary not found: $EXE"; exit 1
fi

log() { echo "[testhub-backup] $*"; }

# 1) stop instance: find pid owning port 3947
# F1-①（testhub e2e 20260904）：两段式停机——先优雅（taskkill 无 /F 发 WM_CLOSE；
# 引擎装控制台 handler 后即真优雅退出：WAL group-commit 队列 + auto_id.dat 有机会
# 落盘），3 秒未退再 /F 硬杀兜底。硬杀是 F1 auto-id 回退（DUPLICATE_KEY 瞬态窗口）
# 的触发器；当前二进制无 handler，stage-1 对控制台进程可能直接被 Windows 拒绝，
# 落到 stage-2——真正的正确性兜底在新引擎 insert 侧自愈（heal_auto_id_on_collision）。
# Git Bash 转义铁律：taskkill 开关写 //PID //F //T（bash 归一为 /PID /F /T）。
pid=$(netstat -ano | grep ":3947" | grep -i LISTENING | awk '{print $5}' | head -1)
if [ -n "${pid:-}" ]; then
  log "stopping instance pid=$pid (graceful first, force after 3s)"
  taskkill //PID "$pid" //T >/dev/null 2>&1 || true
  for _ in $(seq 1 3); do
    netstat -ano | grep ":3947" | grep -qi LISTENING || break
    sleep 1
  done
  if netstat -ano | grep ":3947" | grep -qi LISTENING; then
    log "graceful stop timed out, force kill pid=$pid"
    taskkill //F //T //PID "$pid" >/dev/null 2>&1 || true
  fi
  for _ in $(seq 1 20); do
    netstat -ano | grep ":3947" | grep -qi LISTENING || break
    sleep 1
  done
fi
if netstat -ano | grep ":3947" | grep -qi LISTENING; then
  log "FATAL: port 3947 still busy after stop attempt"; exit 1
fi

# 2) cold copy (instance down -> consistent snapshot: pax.wal + schemas + auto_id)
mkdir -p "$dest"
if cp -r "$DATA_DIR"/. "$dest"/; then
  log "copied $DATA_DIR -> $dest ($(du -sh "$dest" 2>/dev/null | cut -f1))"
else
  log "FATAL: copy failed (continuing to restart, data untouched)"
  copy_failed=1
fi

# 3) restart instance detached (survives this script AND the calling shell's
#    process-tree cleanup). Git Bash `nohup ... &` is NOT a real detach here:
#    the child stays in the script's process tree and gets killed when the
#    PTY wrapper reaps it (2026-09-06 incident: instance died right after the
#    drill reported OK). PowerShell Start-Process creates the process with a
#    fresh hidden console outside the bash tree.
log "restarting instance (detached via Start-Process)"
powershell -Command "\$env:PKS_SERVER_API_KEY='$key'; Start-Process -WindowStyle Hidden -FilePath '$(cygpath -w "$EXE")' -ArgumentList '--server','$ADDR','--data-dir','$DATA_DIR'"

# 4) verify: port listening + authenticated query returns success
ok=""
for _ in $(seq 1 30); do
  if netstat -ano | grep ":3947" | grep -qi LISTENING; then ok=1; break; fi
  sleep 1
done
[ -n "$ok" ] || { log "FATAL: instance did not come back on $ADDR"; exit 1; }
sleep 2
resp=$(curl -s --noproxy '*' -m 8 -X POST "http://$ADDR/dsqp" \
  -H 'Content-Type: application/json' -H "Authorization: Bearer $key" \
  -d '{"operation":"query","table":"test_runs","page":1,"page_size":1}')
echo "$resp" | grep -q '"status":"success"' || { log "FATAL: health query failed: $resp"; exit 1; }

# 5) prune old copies (keep newest $KEEP)
ls -1d "$DEST_ROOT"/weekly-* 2>/dev/null | sort | head -n -"$KEEP" | while read -r old; do
  rm -rf "$old" && log "pruned $old"
done

[ -n "${copy_failed:-}" ] && { log "DONE WITH ERRORS: backup copy failed but instance is back"; exit 1; }
log "OK backup=$dest instance=alive query=passed"
