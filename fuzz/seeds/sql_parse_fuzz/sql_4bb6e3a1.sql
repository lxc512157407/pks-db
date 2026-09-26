stype = int8, sfunc = least_accum
);  -- fails
returns anycompatible language sql as
  'select least($1, $2)'