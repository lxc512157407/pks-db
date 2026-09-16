CREATE TABLE case_truncated_distinct AS
SELECT i::INTEGER AS i,
       CASE WHEN i < 2048 THEN 'aaaaaaaaaaaa' WHEN i < 4096 THEN 'bbbbbbbbbbbb' ELSE 'cccccccccccc' END
           || lpad(i::VARCHAR, 6, '0') AS s
FROM range(6144) r(i)