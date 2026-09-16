SELECT variant_extract_string({'timestamp': timestamp}::VARIANT, '')
FROM test_all_types()
WHERE bool = false