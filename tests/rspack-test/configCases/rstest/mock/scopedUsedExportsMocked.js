import './src/scoped-mock/spy-real.js';
import { iconA } from './src/lazy-barrel';
import { directVal } from './src/scoped-mock/direct-short.js';
import { shortVal } from './src/scoped-mock/short-barrel.js';

rs.mock('./src/scoped-mock/spy-real.js', { spy: true });
rs.mock('./src/lazy-barrel', () => ({
	iconA: 'mock-iconA',
}));
rs.mock('./src/scoped-mock/direct-short.js', () => ({
	directVal: 'mock-direct',
}));
rs.mock('./src/scoped-mock/short-barrel.js', () => ({
	...rs.requireActual('./src/scoped-mock/short-barrel.js'),
	shortVal: 'mock',
}));

it('should preserve short barrel, direct leaf, requireActual, and inline factory isolation under usedExports and inlineExports', () => {
	expect(shortVal).toBe('mock');
	expect(directVal).toBe('mock-direct');
	expect(iconA).toBe('mock-iconA');
	expect(rs.requireActual('./src/scoped-mock/short-barrel.js').extraVal).toBe(
		'ok2',
	);
});
