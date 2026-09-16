SELECT array_cosine_distance([1, NULL, 3]::{type}[3], [1, 2, 3]::{type}[3]);
----
left argument can not contain NULL values