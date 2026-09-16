EXPLAIN SELECT 'a', count(*) FROM csp_filter_key WHERE a > 1
UNION ALL
SELECT 'b', count(*) FROM csp_filter_key WHERE b > 1