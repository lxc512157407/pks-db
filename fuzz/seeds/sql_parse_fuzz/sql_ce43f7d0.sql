SELECT i, count(j)
FROM range(3) t(i)
LEFT JOIN LATERAL (SELECT i AS j FROM range(4) u(k)) s ON (i + j = j * 2)
GROUP BY i
ORDER BY i