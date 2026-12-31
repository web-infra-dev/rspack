import { iconA } from './src/lazy-barrel';

rs.mock('./src/lazy-barrel', () => ({
	iconA: 'mocked-iconA',
}));

it('should mock a side-effect-free barrel without expanding unused leaves', () => {
	expect(iconA).toBe('mocked-iconA');
});
