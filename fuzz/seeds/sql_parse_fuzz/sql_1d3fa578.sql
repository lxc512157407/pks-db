SELECT sum(c2) c0 FROM (SELECT 1) t1(c2) HAVING (SELECT c0)
----
<REGEX>:.*Having clause cannot reference alias.*in correlated subquery.*