const fs = __non_webpack_require__('fs');
const path = __non_webpack_require__('path');

const scriptUrl = import.meta.resolve('./entry-script.js');
const cssUrl = import.meta.resolve('./style.css');
const dataUrl = import.meta.resolve('./data.txt');

it('should support relative and new-url-relative modes for import.meta.resolve', () => {
	expect(typeof scriptUrl).toBe('string');
	expect(typeof cssUrl).toBe('string');
	expect(typeof dataUrl).toBe('string');

	if (scriptUrl.startsWith('relative/')) {
		expect(scriptUrl).toMatch(/^relative\/chunks\/.*\.js$/);
		expect(cssUrl).toMatch(/^relative\/chunks\/.*\.css$/);
		expect(dataUrl).toBe('relative/assets/data.txt');
	} else {
		const staticStats = __STATS__.children[2];
		const bundle = fs.readFileSync(
			path.join(staticStats.outputPath, 'static/main.mjs'),
			'utf-8',
		);
		expect(bundle).toContain('new URL("./chunks/');
		expect(bundle).toContain('new URL("./assets/data.txt", import.meta.url).href');
		expect(scriptUrl).toMatch(/\/static\/chunks\/.*\.mjs$/);
		expect(cssUrl).toMatch(/\/static\/chunks\/.*\.css$/);
		expect(dataUrl).toMatch(/\/static\/assets\/data\.txt$/);
	}
});
