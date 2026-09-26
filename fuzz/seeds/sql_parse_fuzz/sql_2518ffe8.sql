CREATE TABLE case_mixed AS
SELECT i::INTEGER AS i, 'v' || lpad(i::VARCHAR, 6, '0') AS s
FROM range(6144) r(i)