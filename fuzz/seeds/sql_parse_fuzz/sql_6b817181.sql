CREATE TABLE quote AS (
	WITH asks AS (
		SELECT 
			(100.0 * random() + 10.0)::FLOAT AS ask,
			round(20.0 * random() + 5)::INTEGER AS asize,
		FROM range(100)
	)
	SELECT
		ask,
		asize,
		(ask + 5.0 * (random() - 0.5))::FLOAT AS bid,
		round(asize + 2 * (random() - 0.5))::INTEGER AS bsize,
		floor(random() * 10)::INTEGER::VARCHAR::sym_enum AS sym
	FROM asks
)