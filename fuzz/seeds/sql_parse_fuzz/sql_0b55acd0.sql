SELECT
    variant_contains('550e8400-e29b-41d4-a716-446655440000'::UUID::VARIANT,
                     '550e8400-e29b-41d4-a716-446655440000'::UUID::VARIANT),
    variant_contains(INTERVAL '1 month 2 days'::VARIANT, INTERVAL '1 month 2 days'::VARIANT),
    variant_contains('1010'::BIT::VARIANT, '1010'::BIT::VARIANT),
    variant_contains('duck'::BLOB::VARIANT, 'duck'::BLOB::VARIANT)