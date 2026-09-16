SELECT * 
FROM left_table l 
ASOF FULL JOIN right_table r 
	 ON l.symbol = r.symbol 
	AND l.ts >= r.ts 
	AND l.price + r.bid > 300;
----
Not implemented Error: Unsupported ASOF JOIN type (FULL) with arbitrary predicate