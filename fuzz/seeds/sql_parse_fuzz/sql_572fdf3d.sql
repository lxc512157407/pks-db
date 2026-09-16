SELECT count(*)
FROM read_parquet('{TEST_DIR}/prf_non_utf8_probe.parquet') p
JOIN prf_build_non_utf8 b ON p.k = b.k AND p.g >= b.g