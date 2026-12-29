import { iconA, iconB } from './src/lazy-barrel';

rs.mock('./src/lazy-barrel', () => ({
	...rs.requireActual('./src/lazy-barrel'),
	iconA: 'mocked-requireActual-iconA',
}));

it('should preserve barrel for requireActual mock without leaking to unmocked entries', () => {
	expect(iconA).toBe('mocked-requireActual-iconA');
	expect(iconB).toBe('real-iconB');
});
