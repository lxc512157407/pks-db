COPY (SELECT 1 AS a, 2 AS b, 3 AS c) TO '{TEST_DIR}/unparenthesized_partitions' PARTITION BY a, b, HEADER;
----
Parser Error: syntax error at or near "b"