import { neverImported } from "./pkg-unused-facade";
import "./shadowed-class";

function unusedHelper() {
	return neverImported;
}
import { usedFn } from "./facade";
import { deadFnUsed } from "./used-mod";
import { keepAlive } from "./defer-facade";
import { keepShadowAlive } from "./shadowed-inner";
import { keepCjsFacadeAlive } from "./cjs-facade";

it("should prune unused ESM namespace member re-exports while preserving CJS getters and deferred evaluation", () => {
	expect(usedFn()).toBe(42);
	expect(deadFnUsed).toBe(false);
	expect(keepAlive).toBe("ok");
	expect(keepShadowAlive).toBe("alive");
	expect(keepCjsFacadeAlive).toBe("ok");
	expect(globalThis.__deferredNamespaceEvaluated).toBe(true);
	expect(globalThis.__shadowedClassGetterCalled).toBe(2);
	expect(globalThis.__cjsGetterCount).toBe(5);
	expect(globalThis.__cjsFlaggedGetterCount).toBe(1);
	delete globalThis.__deferredNamespaceEvaluated;
	delete globalThis.__shadowedClassGetterCalled;
	delete globalThis.__cjsGetterCount;
	delete globalThis.__cjsFlaggedGetterCount;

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
