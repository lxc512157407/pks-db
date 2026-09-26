INSERT INTO test_structs
VALUES (1, {'name': {'v': 'Row 1', 'id': 1}, 'nested_struct': {'a': 42, 'b': true}}),
       (2, NULL),
       (3, {'name': {'v': 'Row 3', 'id': 3}, 'nested_struct': {'a': 84, 'b': NULL}}),
       (4, {'name': NULL, 'nested_struct': {'a': NULL, 'b': false}})