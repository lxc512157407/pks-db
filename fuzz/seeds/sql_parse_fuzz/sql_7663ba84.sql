INSERT INTO test SELECT
CASE
    WHEN i % 6 = 0 THEN true
    WHEN i % 3 = 0 THEN false
    ELSE NULL
END
FROM range(0, 10000) tbl(i)