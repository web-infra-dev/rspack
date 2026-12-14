/** @type {import('@rspack/test-tools').TDefaultsCaseConfig} */
export default {
	description: "cache true",
	options: () => ({ cache: true }),
	diff: e =>
		e.toMatchInlineSnapshot(`
			- Expected
			+ Received

			@@ ... @@
			-   "cache": false,
			+   "cache": Object {
			+     "maxGenerations": 5,
			+     "passes": Object {
			+       "codeGeneration": true,
			+       "devtool": true,
			+       "loader": true,
			+       "minimize": true,
			+       "module": true,
			+       "resolver": false,
			+     },
			+     "type": "memory",
			+   },
		`)
};
