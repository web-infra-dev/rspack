import { createRequire } from 'node:module';
import { usedAssetUrl } from './shared-urls.js';
import { SHARED_VALUE } from './shared-value.js';

const fs = __non_webpack_require__('fs');
const path = __non_webpack_require__('path');
const vm = __non_webpack_require__('vm');

const scriptUrl = require.resolve('./entry-script');
const cssUrl = require.resolve('./style.css');
const trailingCommaUrl = require.resolve(
	'./data.txt',
);
const computedAssetUrl = require['resolve']('./data.txt');
const manifestUrl = require.resolve('./manifest.json');
const dataUrl = require.resolve('data:text/plain,inline');
const ignoredUrl = require.resolve('ignored');
const createdRequireUrl = createRequire(import.meta.url).resolve('./data.txt');
const weakId = require.resolveWeak('./weak-mod.js');

function resolveConditional(isScript) {
	return require.resolve(isScript ? './entry-script.js' : './data.txt');
}

export function preservedCalls(dyn) {
	return [
		require.resolve(/* webpackIgnore: true */ './data.txt'),
		require.resolve(dyn),
		require.resolve('./data.txt', { paths: [] }),
		require.resolve(require('./arg.js')),
	];
}

it('should bundle JS/CSS entries and inline assets via require.resolve url-bundle mode', () => {
	const childStats = __STATS__.children[0];
	const outputPath = childStats.outputPath;

	expect(SHARED_VALUE).toBe('shared-require-resolve');

	// Asset URLs moved back into main chunk and consistent across forms
	expect(usedAssetUrl).toBe('https://test.cases/path/default/assets/data.txt');
	expect(trailingCommaUrl).toBe(usedAssetUrl);
	expect(computedAssetUrl).toBe(usedAssetUrl);
	expect(createdRequireUrl).toBe(usedAssetUrl);
	expect(manifestUrl).toBe(
		'https://test.cases/path/default/assets/manifest.json',
	);
	expect(dataUrl).toBe('data:text/plain,inline');
	expect(ignoredUrl).toBe('data:,');

	// Conditional static strings resolve both entry and asset branches
	expect(resolveConditional(false)).toBe(usedAssetUrl);
	expect(resolveConditional(true)).toMatch(
		/^https:\/\/test\.cases\/path\/default\/chunks\/.*\.js$/,
	);

	// require.resolveWeak remains module ID mode
	expect(weakId).toBe(null);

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
	expect(cssContent).toContain('.rr-imported');
	expect(cssContent).toContain('.rr-entry');
	expect(fs.existsSync(path.join(outputPath, cssRel.replace(/\.css$/, '.js')))).toBe(
		false,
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
		reqScriptResult: null,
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
	expect(sandbox.reqScriptResult).toBe('rr:shared-require-resolve');

	// Non-static and ignored calls stay untouched while nested require('./arg.js') is bundled
	const mainContent = fs.readFileSync(
		path.join(outputPath, 'default/main.js'),
		'utf-8',
	);
	expect(mainContent).toContain("require.resolve(/* webpackIgnore: true */ './data.txt')");
	expect(mainContent).toContain('require.resolve(dyn)');
	expect(mainContent).toContain("require.resolve('./data.txt', { paths: [] })");
	expect(mainContent).toContain('rr-arg-value');
});
