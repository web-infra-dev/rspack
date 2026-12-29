import * as starAll from './src/scoped-mock/star-top.js';
import {
	aliasedIconA,
	iconA as topStarIconA,
	ns,
} from './src/scoped-mock/top.js';
import { circA } from './src/scoped-mock/circ-a.js';
import { circA as circAFromIndex } from './src/scoped-mock/circ-index.js';

rs.mock('./src/scoped-mock/mid.js', () => ({
	iconA: 'mocked-mid-iconA',
}));
rs.mock('./src/scoped-mock/circ-index.js', () => ({
	iconB: 'mocked-circ-b',
	circA: 'mocked-circ-a',
}));

it('should scope multi-hop export *, named re-export, export * as ns, and circular barrel mocks', () => {
	expect({ ...starAll }.iconA).toBe('mocked-mid-iconA');
	expect(topStarIconA).toBe('mocked-mid-iconA');
	expect(aliasedIconA).toBe('mocked-mid-iconA');
	expect(ns.iconA).toBe('mocked-mid-iconA');
	expect(circA).toBe('circ-mocked-circ-b');
	expect(circAFromIndex).toBe('mocked-circ-a');
});
