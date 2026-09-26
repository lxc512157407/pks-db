SELECT array_cosine_distance([1, 2, 3]::{type}[3], [1, 2, 3, 4]::{type}[4]);
----
array_cosine_distance: Array arguments must be of the same size