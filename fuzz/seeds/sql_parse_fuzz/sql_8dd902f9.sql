SELECT type_param_constraints FROM '{DATA_DIR}/parquet-testing/bug4903.parquet' limit 10
----
<REGEX>:.*Binder Error.*not found in FROM clause.*