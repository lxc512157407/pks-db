CREATE TABLE prefix_truncated AS
SELECT i::INTEGER AS i, 'ppppppppppppp' || lpad(i::VARCHAR, 6, '0') AS s
FROM range(6144) r(i)