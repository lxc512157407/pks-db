insert into tbl(i,k) values (3,10), (6,2) on conflict(i) do update set j = 10;
----