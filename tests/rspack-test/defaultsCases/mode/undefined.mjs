/** @type {import('@rspack/test-tools').TDefaultsCaseConfig} */
export default {
	description: "no mode provided",
	options: () => ({ mode: undefined }),
	diff: e =>
		e.toMatchInlineSnapshot(`
			- Expected
			+ Received

			@@ ... @@
			-     "pureFunctions": false,
			+     "pureFunctions": true,
			@@ ... @@
			-   "mode": "none",
			+   "mode": undefined,
			@@ ... @@
			-     "chunkIds": "natural",
			-     "concatenateModules": false,
			-     "emitOnErrors": true,
			-     "inlineExports": false,
			-     "innerGraph": false,
			-     "mangleExports": false,
			+     "chunkIds": "compact-hashed",
			+     "concatenateModules": true,
			+     "emitOnErrors": false,
			+     "inlineExports": true,
			+     "innerGraph": true,
			+     "mangleExports": true,
			@@ ... @@
			-     "minimize": false,
			+     "minimize": true,
			@@ ... @@
			-     "moduleIds": "natural",
			-     "nodeEnv": false,
			+     "moduleIds": "compact-hashed",
			+     "nodeEnv": "production",
			@@ ... @@
			-     "realContentHash": false,
			+     "realContentHash": true,
			@@ ... @@
			-     "sideEffects": "flag",
			+     "sideEffects": true,
			@@ ... @@
			-       "dedupDepth": 0,
			+       "dedupDepth": 1,
			@@ ... @@
			-       "enforceSizeThreshold": 30000,
			-       "hidePathInfo": false,
			-       "maxAsyncRequests": Infinity,
			-       "maxInitialRequests": Infinity,
			+       "enforceSizeThreshold": 50000,
			+       "hidePathInfo": true,
			+       "maxAsyncRequests": 30,
			+       "maxInitialRequests": 30,
			@@ ... @@
			-         "javascript": 10000,
			-         "unknown": 10000,
			+         "javascript": 20000,
			+         "unknown": 20000,
			@@ ... @@
			-       "usedExports": false,
			+       "usedExports": true,
			@@ ... @@
			-     "usedExports": false,
			+     "usedExports": true,
			@@ ... @@
			-   "performance": false,
			+   "performance": Object {
			+     "hints": "warning",
			+     "maxAssetSize": 307200,
			+     "maxEntrypointSize": 512000,
			+   },
			@@ ... @@
			+       "hash": true,
			@@ ... @@
			+       "hash": true,
		`)
};
