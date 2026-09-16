CALL register_external_resource_type('emptycreate@local', kind := 'catalog', create_function := 'empty_create',
    status_function := 'mock_status', destroy_function := 'mock_destroy')