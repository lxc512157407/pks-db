SELECT $${name: "John, age: 30}$$::STRUCT(name VARCHAR, age INT);
----
can't be cast to the destination type