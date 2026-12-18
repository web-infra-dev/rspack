import './example.css';

const fs = __non_webpack_require__('fs');
const path = __non_webpack_require__('path');
const outputPath = __STATS__.outputPath ?? __STATS__.children[1].outputPath;

it('should keep new URL targets as assets in new-url-relative mode', () => {
	const cssUrl = new URL('./example.css', import.meta.url);
	const txtUrl = new URL('./note.txt', import.meta.url);
	const pngUrl = new URL('./logo.png', import.meta.url);

	expect(cssUrl.href).toMatch(/assets\/example\.css$/);
	expect(txtUrl.href).toMatch(/assets\/note\.txt$/);
	expect(pngUrl.href).toMatch(/images\/logo\.png$/);
	expect(
		fs.readFileSync(path.join(outputPath, 'assets/example.css'), 'utf-8'),
	).toContain('.example { color: red; }');
});
