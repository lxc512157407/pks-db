COPY (SELECT i FROM range(1) tbl(i) UNION ALL SELECT concat('hello', i)::INT i FROM range(1) tbl(i)) to '{TEST_DIR}/overwrite.parquet' (FORMAT PARQUET, USE_TMP_FILE FALSE);
----