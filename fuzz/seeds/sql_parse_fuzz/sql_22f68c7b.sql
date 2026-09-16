with recursive t as MATERIALIZED (select 1 as x union all select x+1 from t where x < 3 order by x) select * from t
----
<REGEX>:.*Parser Error.*recursive query is not allowed.*