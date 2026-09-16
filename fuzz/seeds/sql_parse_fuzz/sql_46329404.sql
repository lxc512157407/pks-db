EXPLAIN ANALYZE
SELECT count(*)
FROM exact_prf_probe p
JOIN exact_prf_build b
  ON p.k = b.k
 AND p.g >= b.g