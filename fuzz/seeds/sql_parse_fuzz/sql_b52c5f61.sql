INSERT INTO test
SELECT i,
       CASE WHEN i%257=0 THEN NULL ELSE (i%2)::INTEGER END,
       CASE
           WHEN i%997=0 THEN NULL
           WHEN i%997=1 THEN ''
           WHEN i=2048 THEN repeat('L', 300000)
           ELSE concat(repeat('value-', 8), i::VARCHAR)
       END,
       CASE WHEN i=32 THEN repeat('x', 300000) ELSE concat('value-', (i%7)::VARCHAR) END
FROM range(4097) t(i)