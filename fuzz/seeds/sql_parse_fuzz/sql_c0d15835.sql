SELECT $${name: test, value: 30}$$::STRUCT("name:" VARCHAR, value INT);
----
can't be cast to the destination type