PIVOT (
  SELECT range, range::VARCHAR as str_range
  FROM range(21)
)
ON range
USING max(str_range), max(str_range)