COPY (SELECT 1 AS a, 2 AS b)
TO '{TEST_DIR}/json_partition_all' (FORMAT JSON, PARTITION_BY (a, b));
----
Not implemented Error: No column to write as all columns are specified as partition columns. WRITE_PARTITION_COLUMNS option can be used to write partition columns.