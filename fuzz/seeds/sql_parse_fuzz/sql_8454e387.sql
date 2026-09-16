SELECT * FROM tbl AT (TIMESTAMP => TIMESTAMP '2020-01-01' + a)
----
AT clause cannot contain column names