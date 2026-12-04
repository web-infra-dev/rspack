import "./unused-facade";
import "./shadowed-class";
import { usedFn } from "./facade";
import { deadFnUsed } from "./used-mod";
import { keepAlive } from "./defer-facade";
import { keepShadowAlive } from "./shadowed-inner";

it("should prune unused ESM namespace member re-exports and preserve deferred namespace evaluation", () => {
	expect(usedFn()).toBe(42);
	expect(deadFnUsed).toBe(false);
	expect(keepAlive).toBe("ok");
	expect(keepShadowAlive).toBe("alive");
	expect(globalThis.__deferredNamespaceEvaluated).toBe(true);
	expect(globalThis.__shadowedClassGetterCalled).toBe(2);
	delete globalThis.__deferredNamespaceEvaluated;
	delete globalThis.__shadowedClassGetterCalled;

	expect(
		__STATS__.modules.find(m => m.name.includes("unused-mod.js"))
	).toEqual(
		expect.objectContaining({
			orphan: true
		})
	);
	expect(
		__STATS__.modules.find(m => m.name.includes("unused-facade.js"))
	).toEqual(
		expect.objectContaining({
			orphan: true
		})
	);
});
