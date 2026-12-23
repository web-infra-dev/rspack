const fs = require('fs');
const path = require('path');

for (const file of ['mf-manifest.json', 'mf-stats.json']) {
	it(`should report the inherited library type in ${file}`, () => {
		const { metaData } = JSON.parse(fs.readFileSync(path.join(__dirname, file), 'utf-8'));

		expect(metaData.remoteEntry.type).toBe('module');
	});
}
