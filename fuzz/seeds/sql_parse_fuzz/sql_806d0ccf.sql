SELECT '9.99999995'::DECIMAL(9,8)::DECIMAL(8,7);
----
Conversion Error: Casting value "9.99999995" to type DECIMAL(8,7) failed: value is out of range!