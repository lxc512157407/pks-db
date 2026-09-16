select [
	row('test'),
	$$(NULL)$$,
	$$('null')$$,
	$$('nUlL')$$,
	$$(NuLl)$$,
	$$("NULLz")$$,
	$$("NULL")$$
] a, a::VARCHAR::STRUCT(a VARCHAR)[] b, a IS NOT DISTINCT FROM b