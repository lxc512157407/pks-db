EXPLAIN ANALYZE
SELECT count(*)
FROM multi_probe p
JOIN multi_build b
  ON p.k1 = b.k1
 AND p.k2 = b.k2