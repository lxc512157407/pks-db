SELECT date_part('isodow', ts), date_part('isodow', ts::timestamp)
FROM range('1992-01-06'::timestamptz, '1992-01-13'::timestamptz, interval 1 day) as t(ts)