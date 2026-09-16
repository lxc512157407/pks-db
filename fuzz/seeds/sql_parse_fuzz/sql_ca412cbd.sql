CREATE TABLE t AS
SELECT concat('foobar-', (i % 2)::VARCHAR) AS s
FROM range(0, 2000) tbl(i)