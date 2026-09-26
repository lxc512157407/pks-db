select (select min(i::int)+tbl.k from varchars) from (values (1), (2), (3)) tbl(k);
----
<REGEX>:.*Conversion Error.*Could not convert string.*