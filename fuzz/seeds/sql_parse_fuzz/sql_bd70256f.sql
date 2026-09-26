select variant_type({'a': 1}::VARIANT, [NULL::VARCHAR]);
----
Binder Error: 'variant_type' does not accept NULL paths