/** @type {import('@rspack/test-tools').TDefaultsCaseConfig} */
export default {
	description: "target node",
	options: () => ({ target: "node" }),
	diff: e =>
		e.toMatchInlineSnapshot(`
			- Expected
			+ Received

			@@ ... @@
			-     "node": false,
			+     "node": true,
			@@ ... @@
			-     "web": true,
			+     "web": false,
			@@ ... @@
			-       "document": true,
			+       "document": false,
			@@ ... @@
			-     "target": "web",
			+     "target": "node",
			@@ ... @@
			-         "exportsOnly": false,
			+         "exportsOnly": true,
			@@ ... @@
			-         "exportsOnly": false,
			+         "exportsOnly": true,
			@@ ... @@
			-         "exportsOnly": false,
			+         "exportsOnly": true,
			@@ ... @@
			-         "exportsOnly": false,
			+         "exportsOnly": true,
			@@ ... @@
			-     "__dirname": "warn-mock",
			-     "__filename": "warn-mock",
			-     "global": "warn",
			+     "__dirname": "eval-only",
			+     "__filename": "eval-only",
			+     "global": false,
			@@ ... @@
			-     "chunkFormat": "array-push",
			+     "chunkFormat": "commonjs",
			@@ ... @@
			-     "chunkLoading": "jsonp",
			+     "chunkLoading": "require",
			@@ ... @@
			-       "jsonp",
			-       "import-scripts",
			+       "require",
			@@ ... @@
			-       "fetch",
			+       "async-node",
			@@ ... @@
			-       "document": true,
			+       "document": false,
			@@ ... @@
			-     "globalObject": "self",
			+     "globalObject": "global",
			@@ ... @@
			-     "publicPath": "auto",
			+     "publicPath": "",
			@@ ... @@
			-     "wasmLoading": "fetch",
			+     "wasmLoading": "async-node",
			@@ ... @@
			-     "workerChunkLoading": "import-scripts",
			+     "workerChunkLoading": "require",
			@@ ... @@
			-     "workerWasmLoading": "fetch",
			+     "workerWasmLoading": "async-node",
			@@ ... @@
			-         "aliasFields": Array [
			-           "browser",
			-         ],
			+         "aliasFields": Array [],
			@@ ... @@
			-           "browser",
			@@ ... @@
			-         "aliasFields": Array [
			-           "browser",
			-         ],
			+         "aliasFields": Array [],
			@@ ... @@
			-           "browser",
			@@ ... @@
			-         "aliasFields": Array [
			-           "browser",
			-         ],
			+         "aliasFields": Array [],
			@@ ... @@
			-           "browser",
			@@ ... @@
			-         "aliasFields": Array [
			-           "browser",
			-         ],
			+         "aliasFields": Array [],
			@@ ... @@
			-           "browser",
			@@ ... @@
			-         "aliasFields": Array [
			-           "browser",
			-         ],
			+         "aliasFields": Array [],
			@@ ... @@
			-           "browser",
			@@ ... @@
			-         "aliasFields": Array [
			-           "browser",
			-         ],
			+         "aliasFields": Array [],
			@@ ... @@
			-           "browser",
			@@ ... @@
			-         "aliasFields": Array [
			-           "browser",
			-         ],
			+         "aliasFields": Array [],
			@@ ... @@
			-           "browser",
			@@ ... @@
			-         "aliasFields": Array [
			-           "browser",
			-         ],
			+         "aliasFields": Array [],
			@@ ... @@
			-           "browser",
			@@ ... @@
			-         "aliasFields": Array [
			-           "browser",
			-         ],
			+         "aliasFields": Array [],
			@@ ... @@
			-           "browser",
			@@ ... @@
			-       "browser",
			+       "node",
			@@ ... @@
			-   "target": "web",
			+   "target": "node",
		`)
};
