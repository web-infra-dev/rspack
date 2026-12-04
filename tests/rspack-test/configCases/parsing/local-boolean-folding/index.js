import { readFileSync } from "node:fs";
import unused from "./unused";
import effect from "./effect";
import { readAfterEval } from "./eval";
import { readAfterDefine } from "./define";
import {
	checkShadowedWrite,
	checkUnreachableClosureWrite,
	readParameter
} from "./nested-shadowing";
import { boo, readA } from "./nested-writes";

let topLevelLet = false;
var topLevelVar = false;
if (topLevelLet || topLevelVar) {
	throw new Error(unused);
}

function render(isOpen) {
	let show = false;
	if (DESKTOP) {
		show = true;
	}
	if (isOpen() && show) {
		throw new Error(unused);
	}
	const showShortcut = false;
	var showPanel = false;
	return [
		show && unused,
		showShortcut ? unused : null,
		showPanel ? unused : null
	];
}

function shadowedWrite() {
	let flag = false;
	{
		let flag = false;
		flag = true;
		if (!flag) throw new Error("shadowed binding was not updated");
	}
	if (flag) throw new Error(unused);
}

if (topLevelVar) {
	throw new Error(effect);
}

it("eliminates dead branches and their side-effect-free dependency without minification", () => {
	let calls = 0;
	expect(render(() => ++calls)).toEqual([false, null, null]);
	expect(calls).toBe(1);
	shadowedWrite();
	checkShadowedWrite();
	checkUnreachableClosureWrite();
	const source = readFileSync(__filename, "utf-8");
	expect(source).not.toContain(["unused", "dependency", "marker"].join("-"));
	expect(globalThis.localBooleanSideEffect).toBe(true);
});

it("keeps reachable writes and observes var initialization order", () => {
	function readEarly() {
		const before = read();
		var flag = false;
		return [before, read()];

		function read() {
			return flag === false ? "initialized" : "uninitialized";
		}
	}

	function readAfterWrite() {
		let flag = false;
		function enable() {
			({ flag } = { flag: true });
		}
		enable();
		return flag ? "written" : "initial";
	}

	function readAfterRedeclaration() {
		var flag = false;
		{
			var flag = true;
		}
		return flag ? "redeclared" : "initial";
	}

	expect(readEarly()).toEqual(["uninitialized", "initialized"]);
	expect(readAfterWrite()).toBe("written");
	expect(readAfterRedeclaration()).toBe("redeclared");
	expect(readAfterEval()).toBe("written");
	expect(readAfterDefine()).toBe("written");
});

it("uses the parameter binding when it shadows an outer boolean", () => {
	expect(readParameter(false)).toBe("false");
	expect(readParameter(true)).toBe("true");
});

it("observes the outer write inside the closure and in a sibling closure", () => {
	expect(readA()).toBe("initial");
	expect(boo()).toBe("updated");
	expect(readA()).toBe("updated");
});

it("preserves the TDZ for a closure called before the let initializer", () => {
	function readEarly() {
		expect(read).toThrow(ReferenceError);
		let a = true;
		return read();

		function read() {
			if (a) return "initialized";
			return "false";
		}
	}

	expect(readEarly()).toBe("initialized");
});
