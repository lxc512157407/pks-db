CREATE EXTERNAL RESOURCE 'aws:ec2:quack' AS "select" (REGION 'eu-west-1')
----
<REGEX>:.*unknown resource type.*