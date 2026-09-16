SELECT v::VARCHAR FROM (VALUES
	(1, '{"a": 1, "b": "x", "c": 100}'::VARIANT),
	(2, '{"a": 2, "b": "y"}'::VARIANT),
	(3, '{"a": 3, "b": "z", "d": [1, 2, 3]}'::VARIANT),
	(4, NULL::VARIANT),
	(5, '{"a": 40, "b": "m"}'::VARIANT),
	(6, '{"a": 6, "b": "hello", "g": "extra"}'::VARIANT),
	(7, '{"a": 7, "b": "aaa"}'::VARIANT),
	(8, '{"a": 5, "b": "q", "e": {"nested": true}}'::VARIANT),
	(9, '{"a": 5, "b": "q"}'::VARIANT),
	(10, '{"a": 100, "b": "z"}'::VARIANT)
) tbl(id, v) ORDER BY v, id