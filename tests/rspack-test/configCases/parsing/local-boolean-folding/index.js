import { readFileSync } from "node:fs";
import {
	readAcrossLetInitialization,
	readAcrossVarInitialization,
	readAfterDestructuring,
	readAfterLoopWrite,
	readAfterVarRedeclaration,
	readConditionallyInitialized,
	readLoopAssignment
} from "./control-flow";
import { readAfterDefine } from "./define";
import { readAfterEval } from "./eval";
import { render } from "./foldable";
import {
	checkBlockShadowing,
	checkClosureShadowing,
	checkUnreachableClosureWrite,
	readParameter
} from "./nested-shadowing";
import { boo, readA } from "./nested-writes";

it("prunes the unused dependency only when local boolean folding is enabled", () => {
	const source = readFileSync(__filename, "utf-8");
	const marker = ["unused", "dependency", "marker"].join("-");
	expect(source.includes(marker)).toBe(!FOLD_LOCAL_BOOLEANS);
});

it("keeps the left operand and module side effects", () => {
	let calls = 0;
	expect(render(() => ++calls)).toEqual([false, null, null]);
	expect(calls).toBe(1);
	const key = FOLD_LOCAL_BOOLEANS
		? "localBooleanFoldingEffect"
		: "localBooleanControlEffect";
	expect(globalThis[key]).toBe(true);
});

it("keeps shadowed bindings independent", () => {
	checkBlockShadowing();
	checkClosureShadowing();
	expect(readParameter(false)).toBe("false");
	expect(readParameter(true)).toBe("true");
});

it("ignores closure writes in unreachable branches", () => {
	checkUnreachableClosureWrite();
});

it("observes the outer write inside the closure and in a sibling closure", () => {
	expect(readA()).toBe("initial");
	expect(boo()).toBe("updated");
	expect(readA()).toBe("updated");
});

it("preserves TDZ and var hoisting for early closure reads", () => {
	expect(readAcrossLetInitialization()).toEqual(["ReferenceError", "initialized"]);
	expect(readAcrossVarInitialization()).toEqual(["uninitialized", "initialized"]);
});

it("handles an initializer that executes only on some paths", () => {
	expect(readConditionallyInitialized(false)).toBe("uninitialized");
	expect(readConditionallyInitialized(true)).toBe("initialized");
});

it("observes writes from one loop iteration in the next", () => {
	expect(readAfterLoopWrite()).toEqual([1]);
});

it("observes for-of assignment targets", () => {
	expect(readLoopAssignment()).toEqual(["on", "off", "on"]);
});

it("observes destructuring writes and var redeclarations", () => {
	expect(readAfterDestructuring()).toBe("written");
	expect(readAfterVarRedeclaration()).toBe("redeclared");
});

it("observes writes introduced by eval and DefinePlugin", () => {
	expect(readAfterEval()).toBe("written");
	expect(readAfterDefine()).toBe("written");
});
