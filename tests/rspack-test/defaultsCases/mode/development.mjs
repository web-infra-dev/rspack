/** @type {import('@rspack/test-tools').TDefaultsCaseConfig} */
export default {
	description: "development",
	options: () => ({ mode: "development" }),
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
			@@ ... @@
			-   "devtool": false,
			+   "devtool": "cheap-module-source-map",
			@@ ... @@
			-   "mode": "none",
			+   "mode": "development",
			@@ ... @@
			-         "localIdentName": "[fullhash]",
			+         "localIdentName": "[uniqueName]-[id]-[local]",
			@@ ... @@
			-         "localIdentName": "[fullhash]",
			+         "localIdentName": "[uniqueName]-[id]-[local]",
			@@ ... @@
			-         "localIdentName": "[fullhash]",
			+         "localIdentName": "[uniqueName]-[id]-[local]",
			@@ ... @@
			-         "exportsDepth": 9007199254740991,
			+         "exportsDepth": 1,
			@@ ... @@
			-     "chunkIds": "natural",
			+     "chunkIds": "named",
			@@ ... @@
			-     "moduleIds": "natural",
			-     "nodeEnv": false,
			+     "moduleIds": "named",
			+     "nodeEnv": "development",
			@@ ... @@
			-       "minRemainingSize": undefined,
			+       "minRemainingSize": 0,
			@@ ... @@
			-           "production",
			+           "development",
			@@ ... @@
			-           "production",
			+           "development",
			@@ ... @@
			-           "production",
			+           "development",
			@@ ... @@
			-       "production",
			+       "development",
		`)
};
