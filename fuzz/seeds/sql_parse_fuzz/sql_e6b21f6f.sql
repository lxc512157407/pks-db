select tinyint::varchar = tinyint::bignum::varchar ,
smallint::varchar = smallint::bignum::varchar ,
int::varchar = int::bignum::varchar ,
bigint::varchar = bigint::bignum::varchar ,
hugeint::varchar = hugeint::bignum::varchar ,
uhugeint::varchar = uhugeint::bignum::varchar ,
utinyint::varchar = utinyint::bignum::varchar ,
usmallint::varchar = usmallint::bignum::varchar ,
uint::varchar = uint::bignum::varchar ,
ubigint::varchar::bignum = ubigint::bignum::varchar
FROM test_all_types()
where tinyint is not null