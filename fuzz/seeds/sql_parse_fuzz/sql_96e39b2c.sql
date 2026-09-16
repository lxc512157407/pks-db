WITH final_cols AS (
    SELECT i AS x
    FROM range(1) t(i)
),
final_people AS (
    SELECT *
    FROM final_cols
    WHERE x >= 5000
    UNION ALL
    SELECT *
    FROM final_cols
    WHERE NOT EXISTS (
        SELECT 1
        FROM final_cols
        WHERE x >= 5000
    )
)
SELECT x, count() OVER () AS full_count
FROM final_people
ORDER BY x DESC
LIMIT 5