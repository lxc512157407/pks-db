select (select * from (select 42) tbl(a) natural join (select 42) tbl(a))
----
<REGEX>:.*Binder Error.*Ambiguous reference to table.*