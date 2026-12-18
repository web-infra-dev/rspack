import './example.css';
import textSource from './note.txt';

const fs = __non_webpack_require__('fs');
const path = __non_webpack_require__('path');
const outputPath = __STATS__.outputPath ?? __STATS__.children[0].outputPath;

it('should keep new URL targets as assets even when matching non-asset rules', () => {
	const cssUrl = new URL('./example.css', import.meta.url);
	const txtUrl = new URL('./note.txt', import.meta.url);
	const svgUrl = new URL('./icon.svg', import.meta.url);
	const pngUrl = new URL('./logo.png', import.meta.url);
	const dataUrl = new URL('data:text/plain,hello', import.meta.url);

	expect(textSource.trim()).toBe('plain note');

	expect(cssUrl.href).toMatch(/assets\/example\.css$/);
	expect(cssUrl.href).not.toContain('object');
	const emittedCss = fs.readFileSync(
		path.join(outputPath, 'assets/example.css'),
		'utf-8',
	);
	expect(emittedCss).toContain('.example { color: red; }');

	expect(txtUrl.href).toMatch(/assets\/note\.txt$/);
	const emittedTxt = fs.readFileSync(
		path.join(outputPath, 'assets/note.txt'),
		'utf-8',
	);
	expect(emittedTxt.trim()).toBe('plain note');

	expect(svgUrl.href).toMatch(/^data:image\/svg\+xml;base64,/);
	expect(dataUrl.href).toBe('data:text/plain,hello');

	expect(pngUrl.href).toMatch(/images\/logo\.png$/);
	expect(fs.existsSync(path.join(outputPath, 'images/logo.png'))).toBe(true);
});
