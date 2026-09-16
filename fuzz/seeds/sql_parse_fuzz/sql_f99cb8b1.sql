SELECT
    CASE
        WHEN operator[1].intermediate_size_bytes < 10_000 THEN NULL
        ELSE operator[1].intermediate_size_bytes
    END AS result
FROM metrics_output