with recursive t as (select 1 as x intersect select x+1 from t where x < 3) select * from t order by x
----