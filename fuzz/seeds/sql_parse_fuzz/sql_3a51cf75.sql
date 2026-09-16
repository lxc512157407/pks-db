WITH
    cte1 AS (
        SELECT
            struct_pack(f := json_extract('[]', '$[*]')) AS s0, struct_pack(ff := c) AS s1, t1.a AS p
        FROM t3
        JOIN t1 USING (c)
    ),
    cte2 AS (
        SELECT
            cte1.s1, cte1.s0, struct_pack(fff := cte1.p) AS s2
        FROM cte1
        JOIN t2 AS t22 ON cte1.p = t22.a
        LEFT JOIN t2 ON t22.b = t2.a
    ),
    cte3 AS (
        SELECT cte2.*
        FROM cte2
        ORDER BY s1, s2
    )
SELECT *
FROM cte3
LIMIT 1