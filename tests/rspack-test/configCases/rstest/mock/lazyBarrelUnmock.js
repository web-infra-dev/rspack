import { iconA } from './src/lazy-barrel';

rs.unmock('./src/lazy-barrel');

it('should keep an unmocked barrel side-effect-free and lazy', () => {
	expect(iconA).toBe('real-iconA');
});
