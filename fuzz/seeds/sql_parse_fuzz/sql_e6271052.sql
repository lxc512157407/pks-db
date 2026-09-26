SELECT ts + (INTERVAL 1 minute) FROM limits WHERE label = 'tsmax';
----
Conversion Error: ICU date overflows timestamp range