const fs = require('fs');
const path = require('path');

it('should load the exposed module', async () => {
	const { App } = await import('./module.js');
	expect(App()).toBe('app');
});

for (const file of ['mf-manifest.json', 'mf-stats.json']) {
	it(`should report the container library type in ${file}`, () => {
		const { metaData } = JSON.parse(fs.readFileSync(path.join(__dirname, file), 'utf-8'));

		expect(metaData.remoteEntry.type).toBe('commonjs-module');
	});
}
