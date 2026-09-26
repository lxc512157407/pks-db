SELECT remap_struct(ROW(1, 2), NULL::ROW(v1 VARCHAR), {'v2': 'i'}, NULL);
----
<REGEX>:.*Binder Error.*Struct remap can only remap named structs.*