import { usedAssetUrl } from './shared-urls.js';
import { SHARED_VALUE } from './shared-value.js';

const fs = __non_webpack_require__('fs');
const path = __non_webpack_require__('path');
const vm = __non_webpack_require__('vm');

const scriptUrl = import.meta.resolve('./entry-script');
const cssUrl = import.meta.resolve('./style.css');
const computedAssetUrl = import.meta['resolve']('./data.txt');
const manifestUrl = import.meta.resolve('./manifest.json');
const dataUrl = import.meta.resolve('data:text/plain,inline');
const ignoredUrl = import.meta.resolve('ignored');
const pkgEntryUrl = import.meta.resolve('imr-pkg');
const pkgJsonUrl = import.meta.resolve('imr-pkg/package.json');

it('should bundle JS/CSS entries and inline assets via import.meta.resolve by default', () => {
	const childStats = __STATS__.children[0];
	const outputPath = childStats.outputPath;

	expect(SHARED_VALUE).toBe('shared-from-split-chunk');

	// Asset URLs moved back into main chunk and consistent across calls
	expect(usedAssetUrl).toBe('https://test.cases/path/default/assets/data.txt');
	expect(computedAssetUrl).toBe(usedAssetUrl);
	expect(manifestUrl).toBe(
		'https://test.cases/path/default/assets/manifest.json',
	);
	expect(pkgJsonUrl).toBe('https://test.cases/path/default/assets/package.json');
	expect(dataUrl).toBe('data:text/plain,inline');
	expect(ignoredUrl).toBe('data:,');

	// Unused URLs tree-shaken by innerGraph with zero empty chunks
	expect(
		fs.existsSync(path.join(outputPath, 'default/assets/unused.txt')),
	).toBe(false);
	expect(
		childStats.assets.some((asset) => asset.name.includes('unused-script')),
	).toBe(false);
	for (const chunk of childStats.chunks) {
		expect(chunk.modules.length).toBeGreaterThan(0);
	}

	// CSS-only entry emitted without a redundant .js file
	const cssRel = new URL(cssUrl).pathname.replace(/^\/path\//, '');
	expect(cssRel).toMatch(/^default\/chunks\/.*\.css$/);
	const cssContent = fs.readFileSync(path.join(outputPath, cssRel), 'utf-8');
	expect(cssContent).toContain('.imr-imported');
	expect(cssContent).toContain('.imr-entry');
	expect(fs.existsSync(path.join(outputPath, cssRel.replace(/\.css$/, '.js')))).toBe(
		false,
	);

	// Bare package specifier uses ESM export condition and bundles JS entry
	const pkgRel = new URL(pkgEntryUrl).pathname.replace(/^\/path\//, '');
	expect(pkgRel).toMatch(/^default\/chunks\/.*\.js$/);
	expect(fs.readFileSync(path.join(outputPath, pkgRel), 'utf-8')).toContain(
		'esm-entry',
	);

	// JS entry loads split chunks via importScripts in worker-like context
	const scriptRel = new URL(scriptUrl).pathname.replace(/^\/path\//, '');
	expect(scriptRel).toMatch(/^default\/chunks\/.*\.js$/);
	const scriptContent = fs.readFileSync(
		path.join(outputPath, scriptRel),
		'utf-8',
	);
	const loadedScripts = [];
	const sandbox = {
		scriptResult: null,
		location: { href: scriptUrl },
		importScripts(url) {
			loadedScripts.push(url);
			const rel = new URL(url).pathname.replace(/^\/path\//, '');
			vm.runInContext(
				fs.readFileSync(path.join(outputPath, rel), 'utf-8'),
				context,
			);
		},
	};
	sandbox.self = sandbox;
	sandbox.globalThis = sandbox;
	const context = vm.createContext(sandbox);
	vm.runInContext(scriptContent, context);
	expect(loadedScripts.length).toBeGreaterThan(0);
	expect(sandbox.scriptResult).toBe('imr:shared-from-split-chunk');
});
