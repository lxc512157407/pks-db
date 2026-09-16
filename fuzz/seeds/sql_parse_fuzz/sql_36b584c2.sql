SELECT p.ts, e.value
FROM range(0,10) p(ts) ASOF JOIN events0 e
ON p.ts <> e.begin
ORDER BY p.ts ASC
----
Binder Error: Missing ASOF JOIN inequality