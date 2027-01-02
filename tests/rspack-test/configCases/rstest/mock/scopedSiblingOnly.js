import { otherVal } from './src/scoped-mock/top.js';

const state = rs.hoisted(() => ({ factoryCalled: false }));
rs.mock('./src/scoped-mock/mid.js', () => {
	state.factoryCalled = true;
	return { iconA: 'mocked-mid-iconA' };
});

it('should not trigger mocked sibling factory when importing independent export through shared barrel', () => {
	expect(otherVal).toBe('real-other');
	expect(state.factoryCalled).toBe(false);
});
