SELECT CAST(ufield AS UNION(val VARCHAR[], omitted BOOLEAN))
FROM read_parquet('{TEMP_DIR}/u.parquet')
ORDER BY id