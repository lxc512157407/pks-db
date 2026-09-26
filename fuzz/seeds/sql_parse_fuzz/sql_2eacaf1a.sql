SELECT index_key({'catalog': NULL::VARCHAR, 'table': 'tbl1'}, 'PRIMARY_tbl1_0', 1);
----
Binder Error: index_key: path field "catalog" cannot be NULL