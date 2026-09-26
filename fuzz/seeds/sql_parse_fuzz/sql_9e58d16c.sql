SELECT o.o_orderkey, o.o_custkey, o.o_totalprice, l.l_orderkey, l.l_partkey, l.l_quantity, l.l_extendedprice
FROM orders o
RIGHT JOIN lineitem l ON o.o_orderkey = l.l_orderkey
    AND l.l_shipmode != 'TRUCK'