SELECT d, DATE_PART(['weekday', 'isodow', 'doy', 'julian'], d) AS parts
FROM dates
ORDER BY 1