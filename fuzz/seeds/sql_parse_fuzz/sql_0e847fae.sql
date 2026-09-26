SELECT 'hello'::ENUM('zzz', 42);
----
<REGEX>:Binder Error.*does not accept type parameters \(VARCHAR, INTEGER\).*