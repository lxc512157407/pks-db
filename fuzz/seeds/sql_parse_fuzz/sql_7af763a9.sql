SELECT abs(coalesce(unnest([-1, -2]), 0)) AS tag, count(*)
FROM range(1)
GROUP BY tag
ORDER BY tag