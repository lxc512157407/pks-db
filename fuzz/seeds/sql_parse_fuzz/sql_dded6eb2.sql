SELECT array_distance(['a','b']::VARCHAR[2],['foo','bar']::VARCHAR[2]);
----
Binder Error: No function matches the given name and argument types