WITH inputs(q) AS (VALUES ('b'), ('a,a'))
SELECT i.q, m.*
FROM inputs i, test_21890_macro(i.q) m
ORDER BY i.q, m.tag, m.node_id