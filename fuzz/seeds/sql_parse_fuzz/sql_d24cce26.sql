SELECT * FROM t1 JOIN BY (TYPE invalid) t2 ON (a = b);
----
<REGEX>:.*not a valid join type.*