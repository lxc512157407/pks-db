select polyf(point(3,4));  -- fail for lack of + operator
  select array[x + 1, x + 2]
$$ language sql