const api = require("./api");
const cycle = require("./cycle");

it("should initialize immutable exports after the concatenated body", () => {
	expect(Object.getOwnPropertyDescriptor(api, "read").value).toBe(api.read);
	expect(api.read()).toBe(42);
});

it("should preserve live bindings and the order of mixed exports", () => {
	expect(Object.keys(api)).toEqual([
		"active",
		"advance",
		"before",
		"counter",
		"default",
		"increment",
		"read"
	]);
	expect(api.before).toBe(40);
	expect(api.counter).toBe(1);
	api.increment();
	expect(api.counter).toBe(2);
	expect(api.default).toBe(1);
	expect(api.active).toBe(1);
	api.advance();
	expect(api.active).toBe(2);
});

it("should publish getters before a circular dependency reads the root", () => {
	expect(cycle.value).toBe(42);
	expect(typeof Object.getOwnPropertyDescriptor(cycle, "value").get).toBe(
		"function"
	);
});
