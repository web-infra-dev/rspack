import './src/pure-spy-wrapper.js';
import { computed } from './src/scoped-mock/spy-real.js';

it('should keep unmocked entry pure wrapper dropped while reading spy-real under usedExports', () => {
	expect(typeof computed).toBe('number');
});
