SELECT lttb(x::DOUBLE, y::DOUBLE, 5 ORDER BY x)
FROM (SELECT i AS x, (i * i)::DOUBLE AS y FROM range(10) t(i))