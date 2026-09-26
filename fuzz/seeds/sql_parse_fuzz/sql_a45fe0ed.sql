INSERT INTO merge_data VALUES
    (1, '{"a":1,"b":2}', '{"b":null}'),
    (2, '{"x":{"y":1}}', '{"x":{"y":null,"z":2}}'),
    (3, NULL, '{"a":1}')