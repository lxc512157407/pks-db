SELECT list_reduce([1, 2], lambda x: x, 100);
----
list_reduce expects a function with 2 or 3 arguments