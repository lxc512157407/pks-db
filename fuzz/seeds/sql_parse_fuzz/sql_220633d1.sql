SELECT items FROM read_parquet('{TEMP_DIR}/list_union.parquet')
ORDER BY id