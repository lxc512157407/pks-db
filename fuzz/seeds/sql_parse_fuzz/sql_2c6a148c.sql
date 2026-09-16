CREATE TABLE partitioned_early_finalize_delayed AS
SELECT
	CASE WHEN i % 13 = 0 THEN ((i / 13) % 16) + 1 ELSE 0 END::INTEGER AS p,
	i::INTEGER AS v
FROM range(0, 12288) tbl(i)