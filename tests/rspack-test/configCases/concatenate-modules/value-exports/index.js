const api = require("./api");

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

it("should publish getters before a context or cache lookup reads the root", () => {
	const cycle = require("./cycle");
	expect(cycle.seed()).toBe(40);
	expect(cycle.value).toBe(42);
	expect(typeof Object.getOwnPropertyDescriptor(cycle, "value").get).toBe(
		"function"
	);
});

it("should publish getters before an eager shared fallback or provider reads the root", () => {
	expect(require("./shared").answer).toBe(42);
});

it("should keep assignments to createRequire live", () => {
	const api = require("./install");
	expect(api.current).toBeNull();
	expect(api.alias).toBeNull();
	api.install();
	expect(api.current).toBe(require("node:module").createRequire);
	expect(api.alias).toBe(api.current);
});
