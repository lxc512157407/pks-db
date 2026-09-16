CREATE OR REPLACE TABLE large_ordered_source AS
SELECT
	(i % 16)::INTEGER AS p,
	((i * 17) % 65536)::INTEGER AS v
FROM range(524288) tbl(i)