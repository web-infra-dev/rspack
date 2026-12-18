import { usedAssetUrl } from './shared-urls.js';
import { SHARED_VALUE } from './shared-value.js';

const fs = __non_webpack_require__('fs');
const path = __non_webpack_require__('path');
const vm = __non_webpack_require__('vm');

const scriptUrl = new URL('./entry-script.js', import.meta.url);

it('should load split chunks for JS bundle-url entries and tree-shake unused asset URLs', () => {
	expect(SHARED_VALUE).toBe('from-shared-chunk');
	expect(usedAssetUrl.href).toMatch(/assets\/used\.txt$/);
	expect(fs.existsSync(path.join(__STATS__.outputPath, 'assets/used.txt'))).toBe(
		true,
	);
	expect(
		fs.existsSync(path.join(__STATS__.outputPath, 'assets/unused.txt')),
	).toBe(false);
	for (const chunk of __STATS__.chunks) {
		expect(chunk.modules.length).toBeGreaterThan(0);
	}
	expect(
		__STATS__.assets.some((asset) => asset.name.includes('unused-script')),
	).toBe(false);

	const scriptFile = scriptUrl.pathname.replace(/^\/path\//, '');
	const scriptContent = fs.readFileSync(
		path.join(__STATS__.outputPath, scriptFile),
		'utf-8',
	);

	// Execute the URL entry script in a worker-like context with importScripts
	const loadedScripts = [];
	const sandbox = {
		result: null,
		location: { href: scriptUrl.href },
		importScripts(url) {
			loadedScripts.push(url);
			const rel = new URL(url).pathname.replace(/^\/path\//, '');
			const code = fs.readFileSync(
				path.join(__STATS__.outputPath, rel),
				'utf-8',
			);
			vm.runInContext(code, context);
		},
	};
	sandbox.self = sandbox;
	sandbox.globalThis = sandbox;
	const context = vm.createContext(sandbox);
	vm.runInContext(scriptContent, context);

	expect(loadedScripts.length).toBeGreaterThan(0);
	expect(sandbox.result).toBe('entry-got:from-shared-chunk');
});
