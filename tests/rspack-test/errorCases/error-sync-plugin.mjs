import assert from "node:assert/strict";
import path from "node:path";
import throwErrorPlugin from "./error-sync-plugin/throw-error-plugin.mjs";

/** @type {import('@rspack/test-tools').TErrorCaseConfig} */
export default {
	description: "should thrown sync error from plugin",
	options() {
		return {
			context: path.join(import.meta.dirname, "error-sync-plugin"),
			entry: "./index.js",
			plugins: [throwErrorPlugin]
		};
	},
	async check({ errors, warnings }) {
		assert.equal(errors.length, 1);
		assert.deepEqual(warnings, []);

		const [error] = errors;
		const pluginLocation = /[/\\]errorCases[/\\]error-sync-plugin[/\\]throw-error-plugin\.mjs:\d+:\d+/;
		assert.equal(error.code, "GenericFailure");
		assert.match(error.message, /^\s*× Error: foo\r?\n/);
		assert.match(error.message, pluginLocation);
		assert.match(error.stack, /^Error: foo\r?\n/);
		assert.match(error.stack, pluginLocation);
	}
};
