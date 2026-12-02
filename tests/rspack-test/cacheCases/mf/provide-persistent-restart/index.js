import a from "./a";
import b from "./b";
import aliased from "alias-state";
import sameAliased from "./aliased";
import before from "before-original";
import after from "after-original";
import value from "./unrelated";
import unversioned from "unversioned";

it("should reconstruct current providers across persistent compiler restarts", async () => {
	await __webpack_init_sharing__("default");
	const scope = __webpack_share_scopes__.default;
	const bareShared = COMPILER_INDEX !== 2 && COMPILER_INDEX !== 3;
	expect(a.bare === b.bare).toBe(bareShared);
	expect(a.prefix).toBe(b.prefix);
	expect(Object.keys(scope["prefix/context"])).toEqual(["2.3.4"]);
	expect(Object.keys(scope.absolute)).toEqual(["4.5.6"]);
	expect(Object.keys(scope["alias-public"])).toEqual(["3.4.5"]);
	expect(Object.keys(scope.before)).toEqual(["3.4.5"]);
	expect(Object.keys(scope.after)).toEqual(["3.4.5"]);
	expect(scope["incorrect-before"]).toBeUndefined();
	expect(scope["incorrect-after"]).toBeUndefined();
	expect(aliased).toBe(sameAliased);
	expect((await scope["alias-public"]["3.4.5"].get())()).toBe(aliased);
	expect((await scope.before["3.4.5"].get())()).toBe(before);
	expect((await scope.after["3.4.5"].get())()).toBe(after);
	if (bareShared) {
		expect(Object.keys(scope.state)).toEqual(["1.2.3"]);
		expect(scope["renamed-state"]).toBeUndefined();
	} else {
		expect(scope.state).toBeUndefined();
		if (COMPILER_INDEX === 3) {
			expect(Object.keys(scope["renamed-state"])).toEqual(["1.2.3"]);
		} else {
			expect(scope["renamed-state"]).toBeUndefined();
		}
	}
	expect(value).toBe(COMPILER_INDEX);
	expect(unversioned).toEqual({ unversioned: true });
	if (COMPILER_INDEX >= 2) {
		expect(Object.keys(scope.unversioned)).toEqual(["9.8.7"]);
	} else {
		expect(scope.unversioned).toBeUndefined();
	}
	if (COMPILER_INDEX < 4) {
		const nextStats = await NEXT_START();
		expect(
			nextStats.warnings.filter(({ message }) =>
				message.includes("shared module unversioned ->")
			)
		).toHaveLength(COMPILER_INDEX === 0 ? 1 : 0);
	}
});
