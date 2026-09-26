select json_transform('42', '"DECIMAL(2,4)"')
----
Binder Error: DECIMAL type scale cannot be greater than width