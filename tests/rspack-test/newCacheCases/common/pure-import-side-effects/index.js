import { value as direct } from "./direct";
import { value as transitive } from "./barrel";

function unused() {
	return [direct, transitive];
}
// Keep both import connections active until the minifier removes the function.
if (typeof unused !== "function") throw new Error("Expected a function");

it("should invalidate cached import annotations when dependency side effects change", async () => {
	expect(globalThis.pureImportCacheEffects || []).toEqual(
		COMPILER_INDEX === 2 ? ["direct", "transitive"] : []
	);
	delete globalThis.pureImportCacheEffects;
	if (COMPILER_INDEX < 3) {
		await NEXT_START();
	}
});
