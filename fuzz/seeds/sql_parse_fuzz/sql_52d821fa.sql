with stage as (
      select
          [1,2,3] as c1,
          [4,5,6] as c2
)
select
     list_transform(
       c1,
       lambda x: list_bool_or(
          list_transform(
            c2,
            lambda y: y == x
          )
       )
     ) as c3
from stage