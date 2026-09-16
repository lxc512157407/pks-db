EXPLAIN ANALYZE
SELECT sum(x)
FROM monotone_math
WHERE asinh(x) > 1