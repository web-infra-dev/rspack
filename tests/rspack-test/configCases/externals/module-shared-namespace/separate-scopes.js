const { getNamespace } = require('./scope-namespace');
const { getSep } = require('./scope-named');

it('should not redeclare the binding for separate concatenated modules', () => {
	expect(getNamespace().sep).toBe('/');
	expect(getSep()).toBe('\\');
});
