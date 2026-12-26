import fs from "node:fs";
import path from "node:path";

export default {
	afterExecute(options) {
		const configs = Array.isArray(options) ? options : [options];
		for (const [index, config] of configs.entries()) {
			const bundle = fs.readFileSync(
				path.join(config.output.path, `bundle${index}.js`),
				"utf-8",
			);
			expect(bundle).toMatchFileSnapshotSync(
				path.join(import.meta.dirname, "__snapshot__", `bundle${index}.js.txt`),
			);
		}
	},
};
