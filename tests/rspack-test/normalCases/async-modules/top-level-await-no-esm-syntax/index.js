// No import/export syntax: top-level await alone marks this as an ES module,
// matching Node.js module syntax detection.
const topLevelThis = this;

function getThis() {
	return this;
}

let value = 0;

it("should treat a module with only top-level await as an ES module", () =>
	require.cache[module.id].exports.then(() => {
		expect(topLevelThis).toBe(undefined);
		expect(getThis()).toBe(undefined);
		expect(value).toBe(42);
	}));

await new Promise(r => setTimeout(r, 50));

value = 42;
