SELECT COALESCE(*COLUMNS(lambda c: {'title': c}.title IN ('a', 'c')))
FROM (SELECT NULL, 2, 3) t(a, b, c)