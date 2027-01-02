import { iconA as starIconA } from './src/scoped-mock/star-top.js';
import {
	aliasedIconA,
	iconA as topStarIconA,
	ns,
} from './src/scoped-mock/top.js';

it('should keep unmocked multi-hop export * imports pointing directly to leaf', () => {
	expect(starIconA).toBe('real-iconA');
	expect(topStarIconA).toBe('real-iconA');
	expect(aliasedIconA).toBe('real-iconA');
	expect(ns.iconA).toBe('real-iconA');
});
