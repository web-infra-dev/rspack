it("should short-circuit optional members of a required JSON module", () => {
	const port = require("./pkg.json").config?.port ?? 3000;
	expect(port).toBe(3000);
	expect(require("./pkg-with-config.json").config?.port ?? 3000).toBe(8080);
	expect(require("./pkg.json").config?.a.b).toBe(undefined);
	expect(require("./pkg.json").config?.["port"]).toBe(undefined);
	expect(require("./pkg.json")?.config?.port).toBe(undefined);
	expect((require("./pkg.json").config)?.port).toBe(undefined);
	expect((require("./pkg.json").config?.port)?.a).toBe(undefined);
});

it("should short-circuit when module.exports is nullish", () => {
	expect(require("./null.cjs")?.a).toBe(undefined);
	expect(require("./null.cjs")?.a.b).toBe(undefined);
	expect(require("./null.cjs")?.a()).toBe(undefined);
	expect(require("./null.cjs")?.()).toBe(undefined);
});

it("should keep non-optional access after the optional member", () => {
	expect(() => require("./cjs.cjs").present?.missing.deep).toThrow(TypeError);
	expect(() => (require("./cjs.cjs").missing?.a).b).toThrow(TypeError);
	expect(() => require("./cjs.cjs").missing.a).toThrow(TypeError);
});

it("should keep optional calls and their this binding", () => {
	const cjs = require("./cjs.cjs");
	expect(require("./cjs.cjs").missing?.()).toBe(undefined);
	expect(require("./cjs.cjs").missing?.().value).toBe(undefined);
	expect(require("./cjs.cjs").missing?.fn()).toBe(undefined);
	expect(require("./cjs.cjs").missing?.fn?.()).toBe(undefined);
	expect(require("./cjs.cjs").nested.missing?.()).toBe(undefined);
	expect(require("./cjs.cjs").getThis?.()).toBe(cjs);
	expect(require("./cjs.cjs")?.getThis()).toBe(cjs);
	expect(require("./cjs.cjs")?.getThis?.()).toBe(cjs);
	expect(require("./cjs.cjs").nested?.getThis()).toBe(cjs.nested);
	expect(require("./cjs.cjs").nested.getThis?.()).toBe(cjs.nested);
});

it("should walk the arguments of an optional call once", () => {
	expect(
		require("./cjs.cjs").nested?.getObject(
			require("./pkg-with-config.json").config?.port
		).value
	).toBe(8080);
	expect(
		require("./cjs.cjs").nested.getObject?.(
			require("./pkg.json").config?.port
		).value
	).toBe(undefined);
});

it("should short-circuit optional members of a required ES module", () => {
	expect(require("./esm.mjs").undef?.value).toBe(undefined);
	expect(require("./esm.mjs").nullable?.value).toBe(undefined);
	expect(require("./esm.mjs").num?.toString()).toBe("42");
	expect(require("./esm.mjs").obj?.value).toBe(123);
	expect(require("./esm.mjs").obj?.missing?.value).toBe(undefined);
});

it("should keep statements separated without semicolons", () => {
	let value = 1
	require("./esm.mjs").undef?.value
	require("./cjs.cjs").nested?.getObject(++value)
	expect(value).toBe(2);
});

it("should only reference the accessed export", () => {
	expect(require("./optional-call.mjs").fn?.()).toBe(false);
	expect(require("./optional-member.mjs").obj?.unusedIsUsed).toBe(false);
	expect(
		require("./cjs.cjs").nested.getObject?.(
			require("./optional-argument.mjs").unusedIsUsed
		)
	).toEqual({ value: false });
});
