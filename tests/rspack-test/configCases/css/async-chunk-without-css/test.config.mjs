import fs from "node:fs";
import path from "node:path";

/** @type {import("../../../..").TConfigCaseConfig} */
export default {
	findBundle(index, options) {
		if (index === 0) {
			const bundle = fs.readFileSync(
				path.join(options.output.path, "main.no-async-css.js"),
				"utf-8"
			);
			expect(bundle).not.toContain("cssLoadStylesheet");
			expect(bundle).not.toContain("cssInstalledChunks");
			expect(bundle).not.toContain(".no-async-css.chunk.css");
			return ["main.no-async-css.css", "main.no-async-css.js"];
		}

		const bundle = fs.readFileSync(
			path.join(options.output.path, "main.with-async-css.js"),
			"utf-8"
		);
		expect(bundle).toContain("cssLoadStylesheet");
		expect(bundle).toContain(".with-async-css.chunk.css");
		expect(bundle).toContain('"async-with-css" == chunkId');
		expect(bundle).not.toContain('"main" == chunkId');
		return ["main.with-async-css.css", "main.with-async-css.js"];
	}
};
