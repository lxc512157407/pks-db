COPY T1(name) from '{DATA_DIR}/csv/line_too_long.csv.gz' (DELIMITER ',', HEADER {header} , COMPRESSION gzip, ALLOW_QUOTED_NULLS false);
----
Maximum line size of 2000000 bytes exceeded