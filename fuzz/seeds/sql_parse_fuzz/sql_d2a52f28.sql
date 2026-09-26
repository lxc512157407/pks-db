CREATE OR REPLACE TABLE wide_ranges AS (
	SELECT 
		id,
		'2026-01-01'::TIMESTAMP + INTERVAL (id * 5 * 2048 // 7) SECONDS AS start,
		'2026-01-01'::TIMESTAMP + INTERVAL ((id + 1) * 5 * 2048 // 7) SECONDS AS stop,
		CHR(65 + (id % 26)::INTEGER) AS symbol,
		149.5 + id * 5 * 2048 / 700.0 AS price,
	FROM range(6) tbl(id)
)