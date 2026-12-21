import { rawCssAssetUrl } from './asset-only.js';

const fs = __non_webpack_require__('fs');
const path = __non_webpack_require__('path');

const cssUrl = new URL('./style.css', import.meta.url);
const scriptUrl = new URL('./script.js', import.meta.url);
const pngUrl = new URL('./logo.png', import.meta.url);

it('should emit static URLs for bundled JS/CSS and asset targets (new-url-relative)', () => {
	const outputPath = __STATS__.outputPath ?? __STATS__.children[2].outputPath;
	const bundleContent = fs.readFileSync(
		path.join(outputPath, 'static/main.mjs'),
		'utf-8',
	);

	expect(bundleContent).toContain('new URL("./chunks/');
	expect(bundleContent).toContain('new URL("./assets/logo.png", import.meta.url)');
	expect(bundleContent).toContain('new URL("./assets/style.css", import.meta.url)');

	expect(cssUrl.href).toMatch(/\/static\/chunks\/.*\.css$/);
	expect(scriptUrl.href).toMatch(/\/static\/chunks\/.*\.mjs$/);
	expect(pngUrl.href).toMatch(/\/static\/assets\/logo\.png$/);
	expect(rawCssAssetUrl.href).toMatch(/\/static\/assets\/style\.css$/);
});
