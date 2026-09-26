SELECT CAST('[NULL, [1,NULL,3], [1,2]]' as INTEGER[3][3]);
----
Conversion Error: Type VARCHAR with value '[1,2]' can't be cast to the destination type INTEGER[3], the size of the array must match the destination type