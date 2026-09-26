SELECT json_deserialize_sql('{"statements":[{"node":{"type":"SET_OPERATION_NODE","cte_map":{},"setop_type":"UNION","children":[null,null],"setop_all":false}}]}');
----
Serialization Error: SetOperationNode children cannot be NULL