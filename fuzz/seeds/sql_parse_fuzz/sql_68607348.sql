SELECT
    variant_contains('{"a": 1, "b": 2}'::JSON::VARIANT, '{"a": 1}'::JSON::VARIANT),
    variant_contains('{"a": 1, "b": 2}'::JSON::VARIANT, '{"b": 2, "a": 1}'::JSON::VARIANT),
    variant_contains('{"a": 1}'::JSON::VARIANT, '{"a": 1, "b": 2}'::JSON::VARIANT),
    variant_contains('{"a": 1}'::JSON::VARIANT, '{"b": 1}'::JSON::VARIANT)