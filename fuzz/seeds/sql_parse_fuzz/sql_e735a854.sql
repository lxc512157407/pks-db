SELECT duckdb_format_sql('SELECT 100.00 * sum(CASE WHEN p_type LIKE ''PROMO%'' THEN l_extendedprice * (1 - l_discount) ELSE 0 END) / sum(l_extendedprice * (1 - l_discount)) AS promo_revenue FROM t') = $$SELECT 100.00 * sum(
    CASE
        WHEN p_type LIKE 'PROMO%' THEN l_extendedprice *(1 - l_discount)
        ELSE 0
    END) / sum(l_extendedprice *(1 - l_discount)) AS promo_revenue
FROM t$$