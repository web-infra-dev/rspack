const api = require("./api");

it("should keep the order of getters and values for a group with only simple declarations", () => {
	const safe = require("./safe");
	expect(Object.keys(safe)).toEqual(["before", "counter", "increment", "read"]);
	expect(Object.getOwnPropertyDescriptor(safe, "read").value).toBe(safe.read);
	expect(safe.read()).toBe(42);
	safe.increment();
	expect(safe.counter).toBe(1);
	expect(safe.read()).toBe(43);
});

it("should preserve live bindings, re-exports and a captured default", () => {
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
	expect(api.read()).toBe(42);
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
