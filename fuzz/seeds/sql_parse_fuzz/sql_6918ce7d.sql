SELECT ts + (INTERVAL (-14) hour) FROM limits WHERE label = 'tsmin';
----
Conversion Error: ICU date overflows timestamp range