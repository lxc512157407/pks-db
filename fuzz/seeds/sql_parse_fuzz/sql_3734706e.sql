CALL register_external_resource_type('q@x', kind := 'catalog', create_function := 'c', destroy_function := 'a..b');
----
<REGEX>:.*'destroy_function' has an empty catalog or schema component.*