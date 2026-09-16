create table unsupported_key as select val from (
	select MAP {
		'hello': '01010101000'::BIT,
		'HELLO': NULL::BIT
	} val
), range(3)