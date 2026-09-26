SELECT g, mode(v) AS m
FROM mode_rewrite
GROUP BY g
HAVING mode(v) = 'a'
ORDER BY mode(v)