SELECT count(*)
FROM probe_cast_up p
JOIN build_cast_up b
  ON p.k = b.k
 AND p.g >= b.g