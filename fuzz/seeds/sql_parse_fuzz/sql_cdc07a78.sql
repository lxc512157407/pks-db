SELECT r, a.value
FROM t, UNNEST(a) AS a(value)
ORDER BY r, a.value