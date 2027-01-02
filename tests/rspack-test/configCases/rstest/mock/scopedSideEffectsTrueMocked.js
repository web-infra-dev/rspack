import './src/pure-wrapper.js';

const state = rs.hoisted(() => ({ ran: false }));
rs.mock('./src/lazy-barrel', () => {
	state.ran = true;
	return {};
});

it('should execute bare import through undeclared pure wrapper under sideEffects true', () => {
	expect(state.ran).toBe(true);
});
