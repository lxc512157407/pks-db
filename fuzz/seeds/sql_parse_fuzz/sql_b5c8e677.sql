SELECT count(list_value)
FROM read_parquet('{TEST_DIR}/bloom_list.parquet')
WHERE list_value[2] = 102