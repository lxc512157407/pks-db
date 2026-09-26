SELECT index_key({'table': 'no_index_tbl'}, 'some_index', 1);
----
Catalog Error: index_key: index "some_index" was not found on table no_index_tbl. No indexes found on this table.