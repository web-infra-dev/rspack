import fs from 'node:fs';
import path from 'node:path';

let outputPath;

export default {
	findBundle(_index, options) {
		outputPath = options.output.path;
		return ['main.mjs'];
	},
	checkStats(step) {
		const source = fs.readFileSync(path.join(outputPath, 'main.mjs'), 'utf-8');
		if (step === '1') {
			expect(source).not.toMatch(
				/new URL\(["'](?:\.\/)?assets\/a\.svg["'],\s*import\.meta\.url\)/,
			);
			expect(source).toContain('/* asset import */');
		} else {
			expect(source).toMatch(
				/new URL\(["'](?:\.\/)?assets\/a\.svg["'],\s*import\.meta\.url\)/,
			);
		}
		return true;
	},
};
