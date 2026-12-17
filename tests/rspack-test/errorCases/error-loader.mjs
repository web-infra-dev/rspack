/** @type {import('@rspack/test-tools').TErrorCaseConfig[]} */
export default [
	{
		description: "should emit error for async-error-loader",
		options() {
			return {
				entry: "./async-error-loader.mjs!./entry-point.js"
			};
		},
		async check(diagnostics) {
			expect(diagnostics).toMatchInlineSnapshot(`
				Object {
				  "errors": Array [
				    Object {
				      "code": "ModuleBuildError",
				      "message": "  × Module build failed (from ./async-error-loader.mjs):  ╰─▶   × Error: this is a callback error        │     at xxx      ",
				      "moduleId": "./async-error-loader.mjs!./entry-point.js",
				      "moduleIdentifier": "<TEST_ROOT>/fixtures/errors/async-error-loader.mjs!<TEST_ROOT>/fixtures/errors/entry-point.js",
				      "moduleName": "./async-error-loader.mjs!./entry-point.js",
				      "moduleTrace": Array [],
				      "stack": undefined,
				    },
				  ],
				  "warnings": Array [],
				}
			`);
		}
	},
	{
		description: "should emit error thrown from raw loader",
		options() {
			return {
				entry: "./throw-error-loader.mjs!./entry-point.js"
			};
		},
		async check(diagnostics) {
			expect(diagnostics).toMatchInlineSnapshot(`
				Object {
				  "errors": Array [
				    Object {
				      "code": "ModuleBuildError",
				      "message": "  × Module build failed (from ./throw-error-loader.mjs):  ╰─▶   × Error: this is a thrown error        │     at xxx      ",
				      "moduleId": "./throw-error-loader.mjs!./entry-point.js",
				      "moduleIdentifier": "<TEST_ROOT>/fixtures/errors/throw-error-loader.mjs!<TEST_ROOT>/fixtures/errors/entry-point.js",
				      "moduleName": "./throw-error-loader.mjs!./entry-point.js",
				      "moduleTrace": Array [],
				      "stack": undefined,
				    },
				  ],
				  "warnings": Array [],
				}
			`);
		}
	},
	{
		description: "should emit error thrown from pitch loader",
		options() {
			return {
				entry: "./throw-error-pitch-loader.mjs!./entry-point.js"
			};
		},
		async check(diagnostics) {
			expect(diagnostics).toMatchInlineSnapshot(`
				Object {
				  "errors": Array [
				    Object {
				      "code": "ModuleBuildError",
				      "message": "  × Module build failed (from ./throw-error-pitch-loader.mjs):  ╰─▶   × Error: this is a thrown error        │     at xxx      ",
				      "moduleId": "./throw-error-pitch-loader.mjs!./entry-point.js",
				      "moduleIdentifier": "<TEST_ROOT>/fixtures/errors/throw-error-pitch-loader.mjs!<TEST_ROOT>/fixtures/errors/entry-point.js",
				      "moduleName": "./throw-error-pitch-loader.mjs!./entry-point.js",
				      "moduleTrace": Array [],
				      "stack": undefined,
				    },
				  ],
				  "warnings": Array [],
				}
			`);
		}
	},
	{
		description: "should emit errors & warnings for irregular-error-loader",
		options() {
			return {
				entry: "./irregular-error-loader.mjs!./entry-point.js"
			};
		},
		async check(diagnostics) {
			expect(diagnostics).toMatchInlineSnapshot(`
				Object {
				  "errors": Array [
				    Object {
				      "code": "ModuleError",
				      "message": "  × Module Error (from <TEST_ROOT>/fixtures/errors/irregular-error-loader.mjs):  │ (Emitted value instead of an instance of Error) null",
				      "moduleId": "./irregular-error-loader.mjs!./entry-point.js",
				      "moduleIdentifier": "<TEST_ROOT>/fixtures/errors/irregular-error-loader.mjs!<TEST_ROOT>/fixtures/errors/entry-point.js",
				      "moduleName": "./irregular-error-loader.mjs!./entry-point.js",
				      "moduleTrace": Array [],
				      "stack": "ModuleError: Module Error (from <TEST_ROOT>/fixtures/errors/irregular-error-loader.mjs):(Emitted value instead of an instance of Error) null    at Object.emitError (<RSPACK_ROOT>/dist/index.js<LINE_COL>)    at Object.default (<ROOT>/tests/rspack-test/fixtures/errors/irregular-error-loader.mjs<LINE_COL>)    at LOADER_EXECUTION (<RSPACK_ROOT>/dist/index.js<LINE_COL>)    at runSyncOrAsync (<RSPACK_ROOT>/dist/index.js<LINE_COL>)    at node:internal/util<LINE_COL>    at new Promise (<anonymous>)    at runSyncOrAsync (node:internal/util<LINE_COL>)    at runLoaderFn (<RSPACK_ROOT>/dist/index.js<LINE_COL>)    at executeLoaderChain (<RSPACK_ROOT>/dist/index.js<LINE_COL>)    at runLoaders (<RSPACK_ROOT>/dist/index.js<LINE_COL>)",
				    },
				    Object {
				      "code": "ModuleError",
				      "message": "  × Module Error (from <TEST_ROOT>/fixtures/errors/irregular-error-loader.mjs):  │ Error",
				      "moduleId": "./irregular-error-loader.mjs!./entry-point.js",
				      "moduleIdentifier": "<TEST_ROOT>/fixtures/errors/irregular-error-loader.mjs!<TEST_ROOT>/fixtures/errors/entry-point.js",
				      "moduleName": "./irregular-error-loader.mjs!./entry-point.js",
				      "moduleTrace": Array [],
				      "stack": "ModuleError: Module Error (from <TEST_ROOT>/fixtures/errors/irregular-error-loader.mjs):Error    at Object.emitError (<RSPACK_ROOT>/dist/index.js<LINE_COL>)    at Object.default (<ROOT>/tests/rspack-test/fixtures/errors/irregular-error-loader.mjs<LINE_COL>)    at LOADER_EXECUTION (<RSPACK_ROOT>/dist/index.js<LINE_COL>)    at runSyncOrAsync (<RSPACK_ROOT>/dist/index.js<LINE_COL>)    at node:internal/util<LINE_COL>    at new Promise (<anonymous>)    at runSyncOrAsync (node:internal/util<LINE_COL>)    at runLoaderFn (<RSPACK_ROOT>/dist/index.js<LINE_COL>)    at executeLoaderChain (<RSPACK_ROOT>/dist/index.js<LINE_COL>)    at runLoaders (<RSPACK_ROOT>/dist/index.js<LINE_COL>)",
				    },
				    Object {
				      "code": "ModuleBuildError",
				      "message": "  × Module build failed (from ./irregular-error-loader.mjs):  ╰─▶   × TypeError: Cannot use 'in' operator to search for 'hideStack' in a string error        │     at xxx        │     at xxx        │     at xxx        │     at xxx        │     at xxx        │     at xxx        │     at xxx      ",
				      "moduleId": "./irregular-error-loader.mjs!./entry-point.js",
				      "moduleIdentifier": "<TEST_ROOT>/fixtures/errors/irregular-error-loader.mjs!<TEST_ROOT>/fixtures/errors/entry-point.js",
				      "moduleName": "./irregular-error-loader.mjs!./entry-point.js",
				      "moduleTrace": Array [],
				      "stack": undefined,
				    },
				  ],
				  "warnings": Array [
				    Object {
				      "code": "ModuleWarning",
				      "message": "  ⚠ Module Warning (from <TEST_ROOT>/fixtures/errors/irregular-error-loader.mjs):  │ (Emitted value instead of an instance of Error) null",
				      "moduleId": "./irregular-error-loader.mjs!./entry-point.js",
				      "moduleIdentifier": "<TEST_ROOT>/fixtures/errors/irregular-error-loader.mjs!<TEST_ROOT>/fixtures/errors/entry-point.js",
				      "moduleName": "./irregular-error-loader.mjs!./entry-point.js",
				      "moduleTrace": Array [],
				      "stack": "ModuleWarning: Module Warning (from <TEST_ROOT>/fixtures/errors/irregular-error-loader.mjs):(Emitted value instead of an instance of Error) null    at Object.emitWarning (<RSPACK_ROOT>/dist/index.js<LINE_COL>)    at Object.default (<ROOT>/tests/rspack-test/fixtures/errors/irregular-error-loader.mjs<LINE_COL>)    at LOADER_EXECUTION (<RSPACK_ROOT>/dist/index.js<LINE_COL>)    at runSyncOrAsync (<RSPACK_ROOT>/dist/index.js<LINE_COL>)    at node:internal/util<LINE_COL>    at new Promise (<anonymous>)    at runSyncOrAsync (node:internal/util<LINE_COL>)    at runLoaderFn (<RSPACK_ROOT>/dist/index.js<LINE_COL>)    at executeLoaderChain (<RSPACK_ROOT>/dist/index.js<LINE_COL>)    at runLoaders (<RSPACK_ROOT>/dist/index.js<LINE_COL>)",
				    },
				    Object {
				      "code": "ModuleWarning",
				      "message": "  ⚠ Module Warning (from <TEST_ROOT>/fixtures/errors/irregular-error-loader.mjs):  │ Error",
				      "moduleId": "./irregular-error-loader.mjs!./entry-point.js",
				      "moduleIdentifier": "<TEST_ROOT>/fixtures/errors/irregular-error-loader.mjs!<TEST_ROOT>/fixtures/errors/entry-point.js",
				      "moduleName": "./irregular-error-loader.mjs!./entry-point.js",
				      "moduleTrace": Array [],
				      "stack": "ModuleWarning: Module Warning (from <TEST_ROOT>/fixtures/errors/irregular-error-loader.mjs):Error    at Object.emitWarning (<RSPACK_ROOT>/dist/index.js<LINE_COL>)    at Object.default (<ROOT>/tests/rspack-test/fixtures/errors/irregular-error-loader.mjs<LINE_COL>)    at LOADER_EXECUTION (<RSPACK_ROOT>/dist/index.js<LINE_COL>)    at runSyncOrAsync (<RSPACK_ROOT>/dist/index.js<LINE_COL>)    at node:internal/util<LINE_COL>    at new Promise (<anonymous>)    at runSyncOrAsync (node:internal/util<LINE_COL>)    at runLoaderFn (<RSPACK_ROOT>/dist/index.js<LINE_COL>)    at executeLoaderChain (<RSPACK_ROOT>/dist/index.js<LINE_COL>)    at runLoaders (<RSPACK_ROOT>/dist/index.js<LINE_COL>)",
				    },
				  ],
				}
			`);
		}
	},
	{
		description: "should emit error for no-return-loader",
		options() {
			return { entry: "./no-return-loader.mjs!./entry-point.js" };
		},
		async check(diagnostics) {
			expect(diagnostics).toMatchInlineSnapshot(`
				Object {
				  "errors": Array [
				    Object {
				      "code": "ModuleBuildError",
				      "message": "  × Module build failed:  ╰─▶   × Final loader(<TEST_ROOT>/fixtures/errors/no-return-loader.mjs) didn't return a Buffer or String      ",
				      "moduleId": "./no-return-loader.mjs!./entry-point.js",
				      "moduleIdentifier": "<TEST_ROOT>/fixtures/errors/no-return-loader.mjs!<TEST_ROOT>/fixtures/errors/entry-point.js",
				      "moduleName": "./no-return-loader.mjs!./entry-point.js",
				      "moduleTrace": Array [],
				      "stack": undefined,
				    },
				  ],
				  "warnings": Array [],
				}
			`);
		}
	},
	{
		description: "should emit error for doesnt-exist-loader",
		options() {
			return {
				entry: "./doesnt-exist-loader!./entry-point.js"
			};
		},
		async check(diagnostics) {
			expect(diagnostics).toMatchInlineSnapshot(`
			Object {
			  "errors": Array [
			    Object {
			      "message": "  × Can't resolve loader './doesnt-exist-loader' in '<TEST_ROOT>/fixtures/errors'",
			      "moduleTrace": Array [],
			      "stack": undefined,
			    },
			  ],
			  "warnings": Array [],
			}
		`);
		}
	},
	{
		description: "should emit error for return-undefined-loader",
		options() {
			return {
				entry: "./return-undefined-loader.mjs!./entry-point.js"
			};
		},
		async check(diagnostics) {
			expect(diagnostics).toMatchInlineSnapshot(`
				Object {
				  "errors": Array [
				    Object {
				      "code": "ModuleBuildError",
				      "message": "  × Module build failed:  ╰─▶   × Final loader(<TEST_ROOT>/fixtures/errors/return-undefined-loader.mjs) didn't return a Buffer or String      ",
				      "moduleId": "./return-undefined-loader.mjs!./entry-point.js",
				      "moduleIdentifier": "<TEST_ROOT>/fixtures/errors/return-undefined-loader.mjs!<TEST_ROOT>/fixtures/errors/entry-point.js",
				      "moduleName": "./return-undefined-loader.mjs!./entry-point.js",
				      "moduleTrace": Array [],
				      "stack": undefined,
				    },
				  ],
				  "warnings": Array [],
				}
			`);
		}
	},
	{
		description: "should emit error for module-exports-object-loader",
		options() {
			return {
				entry: "./module-exports-object-loader!./entry-point.js"
			};
		},
		async check(diagnostics) {
			expect(diagnostics).toMatchInlineSnapshot(`
				Object {
				  "errors": Array [
				    Object {
				      "code": "ModuleBuildError",
				      "message": "  × Module build failed (from ./module-exports-object-loader.js):  ╰─▶   × LoaderRunnerError: Module '<TEST_ROOT>/fixtures/errors/module-exports-object-loader.js' is not a loader (must have normal or pitch function)        │     at xxx        │     at xxx        │     at xxx        │     at xxx        │     at xxx        │     at xxx        │     at xxx        │     at xxx      ",
				      "moduleId": "./module-exports-object-loader.js!./entry-point.js",
				      "moduleIdentifier": "<TEST_ROOT>/fixtures/errors/module-exports-object-loader.js!<TEST_ROOT>/fixtures/errors/entry-point.js",
				      "moduleName": "./module-exports-object-loader.js!./entry-point.js",
				      "moduleTrace": Array [],
				      "stack": undefined,
				    },
				  ],
				  "warnings": Array [],
				}
			`);
		}
	}
];
