SELECT lttb(x::DOUBLE, ts, 3 ORDER BY x)
FROM (SELECT i AS x, TIMESTAMP '2020-01-01' + INTERVAL (i * i) DAY AS ts FROM range(5) t(i))
----
<REGEX>:.*(No function matches|Could not|does not support).*