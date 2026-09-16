SELECT * FROM monthly_sales
    UNPIVOT(sales FOR month IN (''))
    ORDER BY empid;
----
empty column name