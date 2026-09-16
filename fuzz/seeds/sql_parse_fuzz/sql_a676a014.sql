SELECT COUNT(*) FROM t, LATERAL range(
    ts + (CASE WHEN i = 0 THEN INTERVAL '7 minutes' ELSE INTERVAL '0 minutes' END),
    ts + INTERVAL '5 minutes',
    INTERVAL '10 minutes')