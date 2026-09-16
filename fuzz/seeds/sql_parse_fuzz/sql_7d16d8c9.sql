SELECT i, j, filename_tail3: array_to_string(parse_path(filename)[-3:], '/')
FROM parquet_scan('{DATA_DIR}/parquet-testing/glob*/t?.parquet', FILENAME=1)
WHERE filename_tail3 = 'parquet-testing/glob2/t1.parquet'