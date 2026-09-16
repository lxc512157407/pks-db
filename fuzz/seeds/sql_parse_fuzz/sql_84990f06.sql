INSERT INTO foo
SELECT 1, 'world', ['s', 't'], 42
ON CONFLICT DO UPDATE SET
  str = list_reduce(EXCLUDED.str_list, lambda x, y: x || str || y || EXCLUDED.str)