const fs = __non_webpack_require__('fs');
const path = __non_webpack_require__('path');

const targetUrl = new URL('./target', import.meta.url);

it('should switch cleanly between JS bundle-url entry and asset across watch rebuilds', () => {
	const rel = targetUrl.pathname.replace(/^\/path\//, '');
	const content = fs.readFileSync(path.join(__STATS__.outputPath, rel), 'utf-8');
	if (WATCH_STEP === '0') {
		expect(rel).toMatch(/^chunks\/.*\.js$/);
		expect(content).toContain('js-step-0');
	} else if (WATCH_STEP === '1') {
		expect(rel).toBe('assets/target.txt');
		expect(content.trim()).toBe('txt-step-1');
	} else if (WATCH_STEP === '2') {
		expect(rel).toMatch(/^chunks\/.*\.js$/);
		expect(content).toContain('js-step-2');
	}
});
