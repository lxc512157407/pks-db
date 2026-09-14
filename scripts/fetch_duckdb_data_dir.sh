#!/usr/bin/env bash
# 搬运 DuckDB 测试数据 data/{csv,json} -> pks-corpus/external/duckdb-data/（2026-09-15）
# {DATA_DIR} 语料占位依赖：copy/ 目录 52 条 0 行 mismatch 的阻塞物。
set -u
ROOT=F:/datachain/pks-corpus/external/duckdb-data
fetch_dir() {
  local rel="$1"  # 形如 csv / csv/auto / json
  local items
  items=$(gh api "repos/duckdb/duckdb/contents/data/$rel" --paginate --jq '.[] | "\(.type)\t\(.name)\t\(.size)"' 2>/dev/null) || { echo "FAIL list $rel"; return; }
  while IFS=$'\t' read -r typ name size; do
    [ -z "$typ" ] && continue
    if [ "$typ" = "dir" ]; then
      mkdir -p "$ROOT/$rel/$name"
      fetch_dir "$rel/$name"
    else
      local out="$ROOT/$rel/$name"
      [ -s "$out" ] && continue  # 断点续传：已存在非空跳过
      gh api "repos/duckdb/duckdb/contents/data/$rel/$name" -H "Accept: application/vnd.github.raw" > "$out" 2>/dev/null \
        || { echo "FAIL dl $rel/$name"; rm -f "$out"; }
    fi
  done <<< "$items"
}
mkdir -p "$ROOT/csv" "$ROOT/json"
fetch_dir csv
fetch_dir json
echo DONE
find "$ROOT" -type f | wc -l
du -sh "$ROOT"
