explain
from tbl1 asof join 
tbl2 on tbl1.x = tbl2.x 
	and tbl1.ts >= tbl2.ts 
	and (tbl1.ts - tbl2.ts) < interval '1' hours