import { rawCssAssetUrl } from './asset-only.js';

const fs = __non_webpack_require__('fs');
const path = __non_webpack_require__('path');
const vm = __non_webpack_require__('vm');

const cssUrl = new URL('./style.css', import.meta.url);
const scriptUrl = new URL('./script.js', import.meta.url);
const rawJsUrl = new URL('./raw.js', import.meta.url);
const pngUrl = new URL('./logo.png', import.meta.url);
const jsonUrl = new URL('./manifest.json', import.meta.url);
const inlineUrl = new URL('./inline.txt', import.meta.url);
const dataUrl = new URL('data:text/plain,hello', import.meta.url);

const getRelativeOutput = (url) => {
	const pathname = url.pathname;
	return pathname.replace(/^\/path\//, '').replace(/^\//, '');
};

it(`should bundle JS and CSS targets while keeping assets in referencing chunks (${CASE_PREFIX})`, () => {
	const outputPath = __STATS__.outputPath ?? __STATS__.children[0].outputPath;
	const prefix = `${CASE_PREFIX}/`;

	// 1. Bundled CSS entry: includes @import dependency, no extra JS chunk emitted
	const cssFile = getRelativeOutput(cssUrl);
	expect(cssFile).toMatch(new RegExp(`^${prefix}chunks/.*\\.css$`));
	const cssContent = fs.readFileSync(path.join(outputPath, cssFile), 'utf-8');
	expect(cssContent).toContain('.imported { color: blue; }');
	expect(cssContent).toContain('.style { color: green; }');
	expect(
		fs.existsSync(path.join(outputPath, cssFile.replace(/\.css$/, '.js'))),
	).toBe(false);

	// 2. Same CSS referenced from a module with urlBundle: false stays raw asset
	const rawCssFile = getRelativeOutput(rawCssAssetUrl);
	expect(rawCssFile).toBe(`${prefix}assets/style.css`);
	const rawCssContent = fs.readFileSync(
		path.join(outputPath, rawCssFile),
		'utf-8',
	);
	expect(rawCssContent).toContain('@import "./imported.css"');

	// 3. Bundled JS entry: does not execute on URL creation, executes its dependencies when loaded
	const scriptFile = getRelativeOutput(scriptUrl);
	expect(scriptFile).toMatch(new RegExp(`^${prefix}chunks/.*\\.js$`));
	const scriptContent = fs.readFileSync(
		path.join(outputPath, scriptFile),
		'utf-8',
	);
	const sandbox = { result: null };
	vm.runInNewContext(scriptContent, sandbox);
	expect(sandbox.result).toBe('script-from-dep');

	// 4. Asset targets under urlBundle: true are moved back to referencing chunks with no empty async chunks
	const rawJsFile = getRelativeOutput(rawJsUrl);
	expect(rawJsFile).toBe(`${prefix}assets/raw.js`);
	expect(
		fs.readFileSync(path.join(outputPath, rawJsFile), 'utf-8'),
	).toContain('export const raw = true;');

	const pngFile = getRelativeOutput(pngUrl);
	expect(pngFile).toBe(`${prefix}assets/logo.png`);
	expect(fs.existsSync(path.join(outputPath, pngFile))).toBe(true);

	const jsonFile = getRelativeOutput(jsonUrl);
	expect(jsonFile).toBe(`${prefix}assets/manifest.json`);
	expect(
		JSON.parse(fs.readFileSync(path.join(outputPath, jsonFile), 'utf-8')),
	).toEqual({ name: 'bundle-url' });

	expect(inlineUrl.href).toMatch(/^data:text\/plain;base64,/);
	expect(dataUrl.href).toBe('data:text/plain,hello');

	// Verify no extra empty chunks were left behind by optimize_chunks for asset URLs
	const emittedChunkFiles = fs
		.readdirSync(path.join(outputPath, `${prefix}chunks`))
		.sort();
	expect(emittedChunkFiles).toEqual(
		[path.basename(cssFile), path.basename(scriptFile)].sort(),
	);
});
