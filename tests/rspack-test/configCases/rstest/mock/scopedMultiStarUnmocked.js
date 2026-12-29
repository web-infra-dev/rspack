import { iconA, otherVal } from './src/scoped-mock/multi-star.js';

it('should bypass multi-star barrel in unmocked entry', () => {
	expect(iconA).toBe('real-iconA');
	expect(otherVal).toBe('real-other');
});
