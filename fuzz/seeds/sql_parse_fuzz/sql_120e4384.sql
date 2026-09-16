SELECT index_key({'schema': NULL::VARCHAR, 'table': 'tbl1'}, 'PRIMARY_tbl1_0', 1);
----
Binder Error: index_key: path field "schema" cannot be NULL