import { neverImported } from "./pkg-unused-facade";
import "./shadowed-class";
import { usedFn, usedFlagged } from "./facade";
import { deadFnUsed, deadHelperUsed } from "./used-mod";
import { deadFlaggedValUsed } from "./cjs-flagged-esm.cjs";
import { keepAlive } from "./defer-facade";
import { keepShadowAlive } from "./shadowed-inner";
import { keepCjsFacadeAlive } from "./cjs-facade";

function unusedHelper() {
	return neverImported;
}

it("should prune unused single-level namespace member re-exports while preserving deferred evaluation and shadowing", () => {
	expect(usedFn()).toBe(42);
	expect(usedFlagged).toBe(100);
	expect(deadFnUsed).toBe(false);
	expect(deadHelperUsed).toBe(false);
	expect(deadFlaggedValUsed).toBe(false);
	expect(keepAlive).toBe("ok");
	expect(keepShadowAlive).toBe("alive");
	expect(keepCjsFacadeAlive).toBe("ok");
	expect(globalThis.__deferredNamespaceEvaluated).toBe(true);
	expect(globalThis.__shadowedClassGetterCalled).toBe(2);
	expect(globalThis.__cjsTopLevelEvaluated).toBe(true);
	expect(globalThis.__cjsGetterCount).toBeUndefined();
	delete globalThis.__deferredNamespaceEvaluated;
	delete globalThis.__shadowedClassGetterCalled;
	delete globalThis.__cjsTopLevelEvaluated;
	delete globalThis.__cjsGetterCount;

	expect(
		__STATS__.modules.find(m => m.name.includes("unused-mod.js"))
	).toEqual(
		expect.objectContaining({
			orphan: true
		})
	);
	expect(
		__STATS__.modules.find(m => m.name.includes("pkg-unused-facade/index.js"))
	).toEqual(
		expect.objectContaining({
			orphan: true
		})
	);
});
