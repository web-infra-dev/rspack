import { loadWithEvalCallback } from "./eval-callback";

function getEntry(query) {
	return (globalThis.__dynamicImportUnusedLog || []).find(
		entry => entry.query === query
	);
}

it("should tree-shake exports for bare and unconsumed dynamic imports", async () => {
	const cond = true;
	const falseCond = false;
	const allLoaded = new Promise(resolve => {
		const check = () => {
			if (
				globalThis.__dynamicImportUnusedLog &&
				globalThis.__dynamicImportUnusedLog.length >= 17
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
	// void operator
	void import("./mod?3");
	const v = void import("./mod?4");
	expect(v).toBe(undefined);
	// .then() with 0-param arrow function or non-arrow function without `arguments`
	import("./mod?5").then(() => {});
	const thenVal = await import("./mod?6").then(() => 123);
	expect(thenVal).toBe(123);
	await import("./mod?17").then(function () {});
	// Statement-level .then() with null / undefined / no args
	import("./mod?7").then(null, () => {});
	import("./mod?8").then(undefined, () => {});
	import("./mod?9").then();
	// Statement-level .catch() and .finally()
	import("./mod?10").catch(() => {});
	import("./mod?11").finally(() => {});
	import("./mod?12").catch(() => {}).finally(() => {});
	// Non-last element of sequence expression
	const seqVal = (import("./mod?13"), 42);
	expect(seqVal).toBe(42);
	// Logical & conditional expressions at statement level
	cond && import("./mod?14");
	cond ? import("./mod?15") : import("./mod?16");
	falseCond ? import("./mod?15") : import("./mod?16");

	await allLoaded;

	for (let i = 1; i <= 17; i++) {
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
	await import(/* webpackExports: ["a"] */ "./mod?18");
	const entry = getEntry("?18");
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

it("should keep all exports when dynamic import return value is consumed", async () => {
	const cond = true;
	const p1 = import("./used?1");
	expect((await p1).usedExports).toBe(true);

	const getP2 = () => import("./used?2");
	expect((await getP2()).usedExports).toBe(true);

	// Non-arrow 0-param function can access arguments[0]
	const m3 = await import("./used?3").then(function () {
		return arguments[0];
	});
	expect(m3.usedExports).toBe(true);

	// Unknown callback variable
	let captured;
	const cb = m => {
		captured = m;
	};
	await import("./used?4").then(cb);
	expect(captured.usedExports).toBe(true);

	// Consumed .catch() / .finally()
	const m5 = await import("./used?5").catch(() => {});
	expect(m5.usedExports).toBe(true);

	const m6 = await import("./used?6").finally(() => {});
	expect(m6.usedExports).toBe(true);

	// Chained .catch().then(m => ...)
	await import("./used?7")
		.catch(() => {})
		.then(m => {
			expect(m.usedExports).toBe(true);
		});

	// Last element of sequence expression
	const m8 = await (0, import("./used?8"));
	expect(m8.usedExports).toBe(true);

	// Consumed conditional / logical expression
	const m9 = await (cond ? import("./used?9") : null);
	expect(m9.usedExports).toBe(true);

	const m10 = await (cond && import("./used?10"));
	expect(m10.usedExports).toBe(true);

	// Consumed .then(null, ...)
	const m11 = await import("./used?11").then(null, () => {});
	expect(m11.usedExports).toBe(true);

	// Rest parameter arrow callback can consume the namespace
	const m12 = await import("./used?12").then((...args) => args[0]);
	expect(m12.usedExports).toBe(true);

	// Direct eval inside a 0-param non-arrow callback can observe arguments[0]
	const m13 = await loadWithEvalCallback();
	expect(m13.usedExports).toBe(true);

	// Statement-level `.finally()` on an awaited conditional dynamic import calls
	// the exported `finally` binding on the module namespace, not Promise#finally
	globalThis.__finallyExportCalled = 0;
	(await (cond ? import("./finally-mod?1") : import("./finally-mod?2"))).finally();
	expect(globalThis.__finallyExportCalled).toBe(1);
});
