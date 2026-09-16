COPY (SELECT YEAR(ts) AS year, MONTH(ts) AS month, * FROM sensor_data)
TO '{TEST_DIR}/partitioned_append' (FORMAT PARQUET, PARTITION_BY (year, month), APPEND)