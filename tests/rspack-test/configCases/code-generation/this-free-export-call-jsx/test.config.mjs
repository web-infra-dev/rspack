import fs from "node:fs";
import path from "node:path";

const access = name => `[\\w$]*lib[\\w$]*\\.${name}`;

export default {
	findBundle: () => [],
	validate(stats, stderr, options) {
		const config = Array.isArray(options) ? options[0] : options;
		const outputPath = config.output.path;
		const bundle = fs.readFileSync(path.join(outputPath, "bundle0.jsx"), "utf-8");
		for (const name of ["memberThis", "elementThis"]) {
			expect(bundle).toMatch(new RegExp(`\\(0,\\s*${access(name)}\\)\\(`));
		}
		expect(bundle).toMatch(new RegExp(`(?<![\\w$,])${access("plain")}\\(`));
		expect(bundle).not.toMatch(new RegExp(`\\(0,\\s*${access("plain")}\\)\\(`));
	}
};
