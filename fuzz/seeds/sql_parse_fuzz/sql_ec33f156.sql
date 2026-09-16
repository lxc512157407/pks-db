COPY (SELECT i AS part, 'v' || i AS val FROM range(2) t(i))
TO '{TEST_DIR}/json_partition_basic' (FORMAT JSON, PARTITION_BY (part))