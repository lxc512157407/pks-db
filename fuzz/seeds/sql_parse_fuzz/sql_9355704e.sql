create or replace view v1 as
from (select col+5 from s1.t1)