select cast(-2147483648.6::DOUBLE as INTEGER)
----
can't be cast because the value is out of range for the destination type INT32