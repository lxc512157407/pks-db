CREATE TABLE distinct_from_mixed_nulls AS
SELECT CASE WHEN i % 2 = 0 THEN NULL ELSE 5 END::INTEGER AS a
FROM range(10000) t(i)