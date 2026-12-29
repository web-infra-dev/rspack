import { iconA } from './src/lazy-barrel';
import { iconA as midIconA } from './src/scoped-mock/mid.js';

it('should resolve real exports in unmocked entry alongside global setup', () => {
	expect(iconA).toBe('real-iconA');
	expect(midIconA).toBe('real-iconA');
});
