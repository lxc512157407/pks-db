COPY (SELECT p, v FROM ordered_source ORDER BY v)
TO '{TEST_DIR}/ordered_partitioned_non_hive'
(FORMAT PARQUET, PARTITION_BY (p), ORDER_BY (v DESC), HIVE_FILE_PATTERN false)