SELECT (SELECT l_returnfla FROM orders) FROM lineitem
----
l_returnflag