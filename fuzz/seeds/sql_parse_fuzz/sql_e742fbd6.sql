select
	[
		UNPACK([
			UNPACK(COLUMNS(*)),
			a + b
		])
	]
from (
	select 42 a, 21 b
)
----
UNPACK can only be used in combination with a STAR (*) expression or COLUMNS expression