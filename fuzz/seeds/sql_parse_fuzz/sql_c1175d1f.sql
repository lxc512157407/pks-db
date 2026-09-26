SELECT filename LIKE '%copy_cte_data.parquet', count
FROM read_csv('{TEST_DIR}/copy_cte_stats.csv', HEADER = true, AUTO_DETECT = true)