select concat([1], 'hello');
----
Binder Error: Cannot concatenate types INTEGER[] and VARCHAR