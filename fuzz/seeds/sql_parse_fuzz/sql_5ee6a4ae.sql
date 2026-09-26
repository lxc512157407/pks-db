COPY (SELECT YEAR(ts) AS year, MONTH(ts) AS month, * FROM sensor_data)
TO '{TEST_DIR}/partitioned_append' (FORMAT PARQUET, PARTITION_BY (year, month), APPEND, FILENAME_PATTERN 'my_pattern_without_uuid');
----
APPEND mode requires a {uuid} label in filename_pattern