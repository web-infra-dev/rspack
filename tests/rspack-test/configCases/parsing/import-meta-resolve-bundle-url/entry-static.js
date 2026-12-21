const fs = __non_webpack_require__('fs');
const path = __non_webpack_require__('path');

const scriptUrl = import.meta.resolve('./entry-script.js');
const cssUrl = import.meta.resolve('./style.css');
const dataUrl = import.meta.resolve('./data.txt');

export function nonStaticPreserved(dyn) {
	return [
		import.meta.resolve(dyn),
		import.meta.resolve('./data.txt', {}),
		import.meta.resolve(require('./arg.js')),
	];
}

it('should support new-url-relative mode and preserve non-static import.meta.resolve calls', () => {
	const staticStats = __STATS__.children[2];
	const bundle = fs.readFileSync(
		path.join(staticStats.outputPath, 'static/main.mjs'),
		'utf-8',
	);
	expect(bundle).toContain('new URL("./chunks/');
	expect(bundle).toContain('new URL("./assets/data.txt", import.meta.url).href');
	expect(bundle).toContain('import.meta.resolve(dyn)');
	expect(bundle).toContain('from-arg-module');
	expect(scriptUrl).toMatch(/\/static\/chunks\/.*\.mjs$/);
	expect(cssUrl).toMatch(/\/static\/chunks\/.*\.css$/);
	expect(dataUrl).toMatch(/\/static\/assets\/data\.txt$/);
});
