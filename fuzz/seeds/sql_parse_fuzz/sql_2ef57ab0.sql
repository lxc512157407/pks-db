CREATE TABLE partitioned_early_finalize_rotation_source AS
SELECT
	(i % 4)::INTEGER AS p,
	((i * 17) % 32768)::INTEGER AS v,
	hash(i)::DOUBLE AS payload
FROM range(0, 32768) tbl(i)