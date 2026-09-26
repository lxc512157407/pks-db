SELECT $${\\: "escaped", age: 30}$$::STRUCT("\" VARCHAR, age INT);
----
can't be cast to the destination type STRUCT("\" VARCHAR, age INTEGER)