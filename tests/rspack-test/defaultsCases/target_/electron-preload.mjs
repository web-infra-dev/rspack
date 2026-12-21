/** @type {import('@rspack/test-tools').TDefaultsCaseConfig} */
export default {
	description: "target electron-preload",
	options: () => ({ target: "electron-preload" }),
	diff: e =>
		e.toMatchInlineSnapshot(`
			- Expected
			+ Received

			@@ ... @@
			-     "electron": false,
			+     "electron": true,
			@@ ... @@
			-     "electronPreload": false,
			+     "electronPreload": true,
			@@ ... @@
			-     "node": false,
			+     "node": true,
			@@ ... @@
			-       "document": true,
			+       "document": false,
			@@ ... @@
			-     "target": "web",
			+     "target": "electron-preload",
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
			+       "node",
			@@ ... @@
			+       "electron",
			@@ ... @@
			-   "target": "web",
			+   "target": "electron-preload",
		`)
};
