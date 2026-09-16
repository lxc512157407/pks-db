SELECT d
FROM (SELECT d, make_date(year(d), month(d), day(d)) md FROM dates) tbl
WHERE md IS DISTINCT FROM d