SELECT * FROM lineitem WHERE (SELECT SUM(o_orderke) FROM orders)
----
o_orderkey