(SELECT t86.c0, t0.c0 FROM t0, t86) EXCEPT ALL (
	SELECT i,i FROM range(0, 4) r(i)
)