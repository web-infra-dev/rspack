import { a } from './a';

it('should execute split chunks created from named cache groups', () => {
	expect(a()).toBe('ab');
});

it('should use splitChunks.cacheGroups[].filename with modern-module', () => {
	const files = require('fs').readdirSync(__dirname);

	expect(files).toContain('main.js');
	expect(files).not.toContain('a.js');
	expect(files).not.toContain('b.js');
	expect(files.some((file) => /^a-[0-9a-f]{10}\.js$/.test(file))).toBe(true);
	expect(files.some((file) => /^b-[0-9a-f]{10}\.js$/.test(file))).toBe(true);
});
