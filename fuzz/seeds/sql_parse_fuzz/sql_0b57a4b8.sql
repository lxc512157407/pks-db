with recursive t as (select 1 as x union select sum(x+1) from t where x < 3 order by x) select * from t
----