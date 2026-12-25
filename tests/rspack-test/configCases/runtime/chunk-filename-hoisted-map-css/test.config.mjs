import fs from "node:fs";
import path from "node:path";

/** @type {import("../../../..").TConfigCaseConfig} */
export default {
	afterExecute(options) {
		options.forEach((compilerOptions, i) => {
			const source = fs.readFileSync(
				path.join(compilerOptions.output.path, `bundle${i}.js`),
				"utf-8"
			);
			expect(source).toMatch(/\bm0\[chunkId\]/);
		});
	}
};
