SELECT x[2].payload[2].value
FROM (SELECT unnest([(0, {'payload': (10, {'value': 42})})]) AS x)