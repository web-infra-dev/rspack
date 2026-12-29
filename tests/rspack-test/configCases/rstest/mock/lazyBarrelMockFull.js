import { iconA } from './src/lazy-barrel';

rs.mock('./src/lazy-barrel', { mock: true });

it('should expand barrel leaves for { mock: true }', () => {
	expect(iconA).toBe('real-iconA');
});
