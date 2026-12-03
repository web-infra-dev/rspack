function getEntry(query) {
	return (globalThis.__dynamicImportUnusedLog || []).find(
		entry => entry.query === query
	);
}

it("should tree-shake exports for statement-level unconsumed dynamic imports", async () => {
	const allLoaded = new Promise(resolve => {
		const check = () => {
			if (
				globalThis.__dynamicImportUnusedLog &&
				globalThis.__dynamicImportUnusedLog.length >= 7
			) {
				resolve();
			}
		};
		globalThis.__onDynamicImportUnusedLog = check;
		check();
	});

	// Statement-level bare import()
	import("./mod?1");
	// Statement-level await import()
	await import("./mod?2");
	// Statement-level void import() / void await import()
	void import("./mod?3");
	void await import("./mod?4");
	// Statement-level sequence expression
	import("./mod?5"), import("./mod?6");
	// Parenthesized statement-level import()
	(import("./mod?7"));

	await allLoaded;

	for (let i = 1; i <= 7; i++) {
		const entry = getEntry(`?${i}`);
		expect(entry).toBeDefined();
		expect(entry.usedExports).toEqual([]);
	}
});

it("should not poison selectively imported module when also preloaded with bare import()", async () => {
	// Bare preload
	import("./shared");
	// Selective usage
	const { a, usedExports } = await import("./shared");
	expect(a).toBe(1);
	expect(usedExports).toEqual(["a", "usedExports"]);
});

it("should respect explicit webpackExports magic comment on bare import()", async () => {
	await import(/* webpackExports: ["a"] */ "./mod?8");
	const entry = getEntry("?8");
	expect(entry).toBeDefined();
	expect(entry.usedExports).toEqual(["a"]);
});

it("should not collide bare and consumed dynamic context imports", async () => {
	const name = "a";
	import(`./ctx/${name}`);
	const m = await import(`./ctx/${name}`);
	expect(m.value).toBe("ctx-a");
	expect(m.usedExports).toEqual(["usedExports", "value"]);

	// Also verify whole-namespace context import (`referencedExports: `) does not collide with bare (`noReferencedExports`)
	const name2 = "b";
	import(`./ctx2/${name2}`);
	const m2 = await import(`./ctx2/${name2}`);
	expect(Object.keys(m2).sort()).toEqual(["unused", "usedExports", "value"]);
	expect(m2.usedExports).toBe(true);

	// Also verify a string-named export `"[]"` does not collide with bare (`noReferencedExports`)
	import(`./ctx3/${name}`);
	const { "[]": bracketVal } = await import(`./ctx3/${name}`);
	expect(bracketVal).toBe("bracket-export");
});

it("should keep all exports when dynamic import return value is consumed or chained", async () => {
	const cond = true;
	const p1 = import("./used?1");
	expect((await p1).usedExports).toBe(true);

	const getP2 = () => import("./used?2");
	expect((await getP2()).usedExports).toBe(true);

	const getP3 = async () => await import("./used?3");
	expect((await getP3()).usedExports).toBe(true);

	// Non-arrow 0-param function can access arguments[0]
	const m4 = await import("./used?4").then(function () {
		return arguments[0];
	});
	expect(m4.usedExports).toBe(true);

	// Chained .catch() / .finally() are conservatively treated as consumed
	const m5 = await import("./used?5").catch(() => {});
	expect(m5.usedExports).toBe(true);

	const m6 = await import("./used?6").finally(() => {});
	expect(m6.usedExports).toBe(true);

	// Non-statement sequence / conditional / logical expressions
	const m7 = await (0, import("./used?7"));
	expect(m7.usedExports).toBe(true);

	const m8 = await (cond ? import("./used?8") : null);
	expect(m8.usedExports).toBe(true);

	const m9 = await (cond && import("./used?9"));
	expect(m9.usedExports).toBe(true);
});
