const fs = require("fs");

it("preserves optional chaining after require() on JSON modules", () => {
	// Issue #18505 exact repro
	const port = require("./pkg.json").config?.port ?? 3000;
	expect(port).toBe(3000);

	expect(require("./pkg-with-config.json").config?.port ?? 3000).toBe(8080);
	expect(require("./pkg-with-config.json").config?.host ?? "localhost").toBe(
		"localhost"
	);
	expect(require("./pkg.json").a?.b.c).toBe(undefined);
	expect(require("./pkg.json")?.config?.port).toBe(undefined);
	expect(require("./pkg.json").config?.["port"]).toBe(undefined);
	expect(require("./pkg-with-config.json")["config"]?.["port"]).toBe(8080);
	expect(require("./pkg-with-config.json")?.["config"]?.["port"]).toBe(8080);
	expect((require("./pkg.json").config)?.port).toBe(undefined);
	expect((require("./pkg.json"))?.config?.port).toBe(undefined);
	expect(require("./pkg-with-config.json").config.port).toBe(8080);
});

it("preserves optional chaining on CommonJS modules and nullish exports", () => {
	const cjsMod = require("./cjs-mod.cjs");
	expect(require("./null-cjs.cjs")?.a?.b).toBe(undefined);
	expect(require("./null-cjs.cjs")?.a.b).toBe(undefined);
	expect(require("./null-cjs.cjs")?.()).toBe(undefined);

	expect(require("./cjs-mod.cjs").missing?.b.c).toBe(undefined);
	expect(require("./cjs-mod.cjs").nested?.inner.value).toBe(42);
	expect(() => require("./cjs-mod.cjs").present?.missing.deep).toThrow(
		TypeError
	);

	// Optional calls and `this` binding
	expect(require("./cjs-mod.cjs").missingFn?.()).toBe(undefined);
	expect(require("./cjs-mod.cjs").getThis?.()).toBe(cjsMod);
	expect(require("./cjs-mod.cjs")?.missingFn?.()).toBe(undefined);
	expect(require("./cjs-mod.cjs")?.getThis?.()).toBe(cjsMod);
	expect(require("./cjs-mod.cjs").nested.missingFn?.()).toBe(undefined);
	expect(require("./cjs-mod.cjs").nested.getThis?.()).toBe(cjsMod.nested);
	expect(require("./cjs-mod.cjs").missingNested?.fn()).toBe(undefined);
	expect(require("./cjs-mod.cjs").missingNested?.fn?.()).toBe(undefined);
	expect(require("./cjs-mod.cjs").nested?.getThis()).toBe(cjsMod.nested);
	expect(require("./cjs-mod.cjs").nested.getThis()).toBe(cjsMod.nested);

	// Nested optional calls inside longer chains
	expect(require("./cjs-mod.cjs").missingFn?.().bar).toBe(undefined);
	expect(require("./cjs-mod.cjs").nested.missingFn?.().bar).toBe(undefined);
	expect(require("./cjs-mod.cjs").nested.getObj?.().bar).toBe("ok");
	expect(
		require("./cjs-mod.cjs").nested.getObj?.(
			require("./pkg-with-config.json").config?.port
		).bar
	).toBe(8080);
});

it("preserves optional chaining after require() on ESM modules and tree shaking", () => {
	expect(require("./esm-mod.mjs").undef?.prop).toBe(undefined);
	expect(require("./esm-mod.mjs").nullable?.prop).toBe(undefined);
	expect(require("./esm-mod.mjs").obj?.value).toBe(123);
	expect(require("./esm-mod.mjs").obj?.missing).toBe(undefined);
	expect(require("./esm-mod.mjs").num?.toString()).toBe("42");
	expect(require("./esm-mod.mjs").missingExport?.prop).toBe(undefined);
	expect(require("./esm-mod.mjs").fn?.()).toBe("called");
	expect(require("./esm-mod.mjs").missingFn?.().bar).toBe(undefined);

	// Inlined and mangled ESM exports with optional chaining + tree shaking
	expect(require("./tree-shake.mjs").undef?.prop).toBe(undefined);
	expect(require("./tree-shake.mjs").nullable?.prop).toBe(undefined);
	expect(require("./tree-shake.mjs").num?.toString()).toBe("42");
	expect(require("./tree-shake.mjs").obj?.value).toBe(123);
	expect(require("./tree-shake.mjs").obj?.missing).toBe(undefined);
	expect(require("./tree-shake.json").config?.port ?? 3000).toBe(3000);

	// ASI boundary statement starts (both normal and inlined exports)
	let asiCheck = 1
	require("./tree-shake.mjs").undef?.prop
	require("./pkg.json").config?.port
	expect(asiCheck).toBe(1);

	const bundle = fs.readFileSync(__filename, "utf-8");
	expect(bundle).not.toContain("SHOULD_BE_TREE_" + "SHAKEN_JSON");
	expect(bundle).not.toContain("unusedExport: " + "unusedExport");
});
