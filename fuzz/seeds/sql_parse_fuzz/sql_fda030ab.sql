ALTER TABLE test ALTER i SET TYPE VARCHAR USING othertable.j
----
Binder Error: Cannot extract field 'othertable' from expression "#0"