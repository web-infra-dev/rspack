import './src/pure-spy-wrapper.js';

rs.mock('./src/scoped-mock/spy-real.js', { spy: true });

it('should keep MockFull helper dependencies alive when bare-imported via pure wrapper under usedExports', () => {
	expect(true).toBe(true);
});
