CREATE TABLE probes AS
	SELECT key, ts
	FROM range(1,3) k(key) CROSS JOIN range(0,10) t(ts)