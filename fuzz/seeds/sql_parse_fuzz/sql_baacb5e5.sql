CREATE TABLE partitioned_rotation_metadata_source AS
SELECT
	(i % 2)::INTEGER AS p,
	i::INTEGER AS v
FROM range(16384) tbl(i)