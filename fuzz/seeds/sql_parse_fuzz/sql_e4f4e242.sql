SELECT ABS(x {modifier} NULLS) FROM range(10) tbl(x)
----
Parser Error: RESPECT/IGNORE NULLS is not supported for non-window functions