import { iconA } from './src/scoped-mock/mid.js';

rs.mock('./src/scoped-mock/mid.js', () => ({
	iconA: 'mocked-mid-iconA',
}));

it('should mock mid barrel in scoped entry alongside setup entry', () => {
	expect(iconA).toBe('mocked-mid-iconA');
});
