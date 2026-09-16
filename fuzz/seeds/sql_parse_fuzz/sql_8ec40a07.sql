COPY (
    SELECT i AS a,
        i + 10 AS b,
        CASE
            WHEN i % 100 = 50 THEN 51
            ELSE i % 100
        END AS c,
        CASE
            WHEN i >= 6144 AND i % 1000 = 500 THEN 501
            ELSE i % 1000
        END AS g
    FROM RANGE(12288) t(i)
) TO '{TEST_DIR}/multifile_b.parquet' (ROW_GROUP_SIZE 2048, WRITE_BLOOM_FILTER FALSE)