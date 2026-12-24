import fs from "node:fs";
import path from "node:path";
import { CaseSensitivePlugin } from "@rspack/core";

const context = path.join(import.meta.dirname, "error-case-sensitive");
const isCaseInsensitiveFilesystem = fs.existsSync(path.join(context, "FILE.js"));

export default isCaseInsensitiveFilesystem
	? {
		description: "should emit warning for case-preserved disk",
		options() {
			return {
				context,
				mode: "development",
				entry: "./case-sensitive",
				plugins: [new CaseSensitivePlugin()]
			};
		},
		async check(diagnostics) {
			expect(diagnostics).toMatchInlineSnapshot(`
				Object {
				  "errors": Array [],
				  "warnings": Array [
				    Object {
				      "code": "Sensitive Warn",
				      "message": "  ⚠ There are multiple modules with names that only differ in casing.  │   - <TEST_ROOT>/errorCases/error-case-sensitive/FILE.js  │     - used by <TEST_ROOT>/errorCases/error-case-sensitive/case-sensitive.js  │   - <TEST_ROOT>/errorCases/error-case-sensitive/file.js  │     - used by <TEST_ROOT>/errorCases/error-case-sensitive/case-sensitive.js  │ ",
				      "moduleTrace": Array [],
				      "stack": undefined,
				    },
				  ],
				}
			`);
		}
	}
	: {
		description: "should emit error for case-sensitive",
		options() {
			return {
				context,
				mode: "development",
				entry: "./case-sensitive"
			};
		},
		async check(diagnostics) {
			expect(diagnostics).toMatchInlineSnapshot(`
			Object {
			  "errors": Array [
			    Object {
			      "loc": "2:9-17",
			      "message": "  × Module not found: Can't resolve './FILE' in '<TEST_ROOT>/errorCases/error-case-sensitive'   ╭─[2:0] 1 │ require(\\"./file\\"); 2 │ require(\\"./FILE\\");   · ─────────────────   ╰────",
			      "moduleId": "./case-sensitive.js",
			      "moduleIdentifier": "<TEST_ROOT>/errorCases/error-case-sensitive/case-sensitive.js",
			      "moduleName": "./case-sensitive.js",
			      "moduleTrace": Array [],
			      "stack": undefined,
			    },
			  ],
			  "warnings": Array [],
			}
		`);
		}
	};
