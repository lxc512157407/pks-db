ALTER SEQUENCE sequence1 OWNED BY tablename OWNED BY tablename2;
----
Parser Error: Owned by value should be passed at most once