import { readFileSync } from "node:fs";
import { join, posix } from "node:path";

let outputPath;
let initialDirectory;

export default {
	findBundle(_index, options) {
		outputPath = options.output.path;
		return [];
	},
	checkStats(step, stats) {
		const shared = stats.assets.find(asset => asset.name?.endsWith("/shared.mjs"));
		const directory = posix.dirname(shared.name);
		if (step === "0") initialDirectory = directory;
		else expect(directory).not.toBe(initialDirectory);

		const entry = readFileSync(join(outputPath, "index.mjs"), "utf8");
		expect(entry).toContain(`export * from "./${directory}/side.mjs"`);
		return true;
	}
};
