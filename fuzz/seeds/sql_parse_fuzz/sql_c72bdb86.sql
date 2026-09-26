select * from rngfunct(1) with ordinality as z(a,b,ord) where b > 100;   -- ordinal 2, not 1
select a,b,ord from rngfunct(1) with ordinality as z(a,b,ord)