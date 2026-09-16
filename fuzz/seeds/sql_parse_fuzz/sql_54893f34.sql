SELECT o.o_orderkey, o.o_custkey, o.o_totalprice, l.l_orderkey, l.l_partkey, l.l_quantity, l.l_extendedprice
FROM orders o
FULL OUTER JOIN lineitem l ON o.o_orderkey = l.l_orderkey
    AND o.o_totalprice > 100 AND l.l_shipmode = 'SHIP'