/** @type {import('@rspack/test-tools').TDefaultsCaseConfig} */
export default {
	description: "cache filesystem",
	options: () => ({ cache: { type: "persistent" } }),
	diff: e =>
		e.toMatchInlineSnapshot(`
			- Expected
			+ Received

			@@ ... @@
			-   "cache": false,
			+   "cache": Object {
			+     "buildDependencies": Array [],
			+     "maxAge": 604800,
			+     "maxMemoryGenerations": Infinity,
			+     "name": "none",
			+     "passes": Object {
			+       "codeGeneration": true,
			+       "devtool": true,
			+       "loader": true,
			+       "minimize": true,
			+       "module": true,
			+       "resolver": false,
			+     },
			+     "portable": false,
			+     "readonly": false,
			+     "storage": Object {
			+       "directory": "<cwd>/node_modules/.cache/rspack",
			+       "location": "<cwd>/node_modules/.cache/rspack/none",
			+       "type": "filesystem",
			+     },
			+     "type": "persistent",
			+     "version": "",
			+   },
		`)
};
