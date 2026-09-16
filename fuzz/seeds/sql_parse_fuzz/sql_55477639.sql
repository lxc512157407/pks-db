SELECT unnest([
	typeof(hugeint_value) || ':' || hugeint_value::VARCHAR,
	typeof(bignum_value) || ':' || bignum_value::VARCHAR,
	typeof(plus_bignum_value) || ':' || plus_bignum_value::VARCHAR,
	typeof(negative_bignum_value) || ':' || negative_bignum_value::VARCHAR,
	typeof(signed_hugeint_value) || ':' || signed_hugeint_value::VARCHAR,
	typeof(unsigned_hugeint_value) || ':' || unsigned_hugeint_value::VARCHAR,
	typeof(leading_zero_bignum_value) || ':' || leading_zero_bignum_value,
	typeof(decimal_value) || ':' || decimal_value::VARCHAR,
	typeof(whitespace_bignum_value) || ':' || whitespace_bignum_value::VARCHAR,
	typeof(negative_whitespace_bignum_value) || ':' || negative_whitespace_bignum_value::VARCHAR,
	typeof(thousands_bignum_value) || ':' || thousands_bignum_value::VARCHAR
])
FROM read_csv_auto('{TEST_DIR}/csv_large_integer_detection.csv', thousands = ',')