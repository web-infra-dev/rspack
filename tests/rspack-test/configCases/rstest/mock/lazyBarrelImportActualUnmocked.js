import { iconA } from './src/lazy-barrel';

it('should not include unused leaves in an unmocked entry alongside an importActual mock', () => {
	expect(iconA).toBe('real-iconA');
});
