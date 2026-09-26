CREATE TABLE substring_truncated_stats AS
SELECT i::INTEGER AS i, repeat('p', 13) || lpad(i::VARCHAR, 6, '0') AS s
FROM range(500000) r(i)