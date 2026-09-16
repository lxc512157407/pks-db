SELECT array_cross_product(l, r) FROM (VALUES
	([-1, -2, 3]::{TYPE}[3], [4, 0, -8]::{TYPE}[3]),
	([1,2,3]::{TYPE}[3], [1,5,7]::{TYPE}[3]),
	([1,2,3]::{TYPE}[3], NULL::{TYPE}[3]),
	(NULL::{TYPE}[3], [1,5,7]::{TYPE}[3]),
	(NULL::{TYPE}[3], NULL::{TYPE}[3])
) as t(l,r)