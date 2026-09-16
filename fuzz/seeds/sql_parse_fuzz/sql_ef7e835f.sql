CREATE SECRET hf1 (
	TYPE HUGGINGFACE,
	PROVIDER config,
    TOKEN 'bla'
)
----
Secret provider "config" for type "huggingface" does not exist, but it exists in the httfps extension.