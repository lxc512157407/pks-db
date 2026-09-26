SELECT remap_struct(
	[ {'first_name': 'Alice'} ],
	NULL::STRUCT(given_name VARCHAR, verified BOOLEAN)[],
	{ 'list': ROW('array', { 'given_name': 'first_name' }) },
	{ 'list': { 'verified': NULL::BOOLEAN } }
)