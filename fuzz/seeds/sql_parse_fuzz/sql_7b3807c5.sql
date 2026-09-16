COPY (
    SELECT CASE WHEN i % 7 = 0 THEN NULL ELSE i END AS a,
        i + 1 AS b,
        CASE WHEN i % 11 = 0 THEN NULL ELSE i + 2 END AS c,
        hash(i)::VARCHAR AS d,
        hash(i + 1)::VARCHAR AS e,
        hash(i + 2)::VARCHAR AS f,
        hash(i + 3)::VARCHAR AS g,
        hash(i + 4)::VARCHAR AS h,
        hash(i + 5)::VARCHAR AS ii,
        i + 9 AS j
    FROM RANGE(8192) t(i)
) TO '{TEST_DIR}/cost_model_gap.parquet' (ROW_GROUP_SIZE 2048, WRITE_BLOOM_FILTER FALSE)