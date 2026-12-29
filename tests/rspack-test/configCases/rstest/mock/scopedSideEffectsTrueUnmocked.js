import './src/pure-wrapper.js';
import { iconA } from './src/lazy-barrel';

it('should drop undeclared pure wrapper bare import in unmocked entry under sideEffects true', () => {
	expect(iconA).toBe('real-iconA');
});
