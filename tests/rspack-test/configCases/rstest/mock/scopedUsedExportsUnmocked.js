import { iconB } from './src/lazy-barrel';
import { shortVal } from './src/scoped-mock/short-barrel.js';
import { unmockedVal } from './src/scoped-mock/unmocked-short.js';

it('should rewire unmocked barrel to leaf while inlining independent short constants', () => {
	expect(shortVal).toBe('ok');
	expect(unmockedVal).toBe('ok');
	expect(iconB).toBe('real-iconB');
});
