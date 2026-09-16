SELECT t.id, p.id
FROM null_trades t ASOF LEFT JOIN null_prices p
  ON t.symbol IS NOT DISTINCT FROM p.symbol
 AND t.venue = p.venue
 AND t.ts >= p.ts
WHERE t.id = 3