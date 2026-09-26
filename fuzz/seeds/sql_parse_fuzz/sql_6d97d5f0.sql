SELECT part, date_part(part, '2024-03-10 03:30:00-04'::TIMESTAMPTZ)
FROM (VALUES ('era'),('year'),('quarter'),('month'),('day'),('dayofweek'),('isodow'),
             ('dayofyear'),('week'),('isoyear'),('yearweek'),('hour'),('minute'),('second'),
             ('timezone'),('timezone_hour'),('timezone_minute')) t(part)