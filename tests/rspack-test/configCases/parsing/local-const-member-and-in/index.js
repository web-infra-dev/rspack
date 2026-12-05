import * as Icons from "./icons";
import * as VueNs from "./vue-ns";
import * as ShadowNs from "./shadow-ns";
import * as MutNs from "./mut-ns";
import * as CrossNs from "./cross-fn-ns";
import { CALL_PREFIX, makeIcons } from "./call-factory";
import { readViaDirectEval } from "./eval-mut";

const TOP_PREFIX = "onVnode";
const TOP_HOOK = `${TOP_PREFIX}BeforeMount`;
const MISSING_HOOK = `${TOP_PREFIX}MissingHook`;
const TOP_IN_HIT = TOP_HOOK in VueNs;
const TOP_MISSING_IN_HIT = MISSING_HOOK in VueNs;

let topLevelSwitchTdzError = null;
try {
	const topBranch = 2;
	switch (topBranch) {
		case 1:
			const topSwitchKey = "LongMissingName";
			void MutNs[topSwitchKey];
			break;
		case 2:
			// @ts-ignore unbraced module-level switch-case TDZ across cases
			void MutNs[topSwitchKey];
			break;
	}
} catch (err) {
	topLevelSwitchTdzError = err;
}

const CALL_MEMBER_KEY = `${CALL_PREFIX}era`;
const callMemberValue = makeIcons()[CALL_MEMBER_KEY];

function renderIcon(cond) {
	const prefix = "onVnode";
	const dynamicName = "Camera";
	const editKey = "Edit";
	const hookProp = `${prefix}BeforeMount`;
	const deadBranch = false;
	if (deadBranch) {
		require("./non-existent-dead-branch-module");
	}
	if (cond) {
		return [Icons[dynamicName], Icons[editKey](), Icons[hookProp]];
	}
	return [];
}

function renderWithShadowedBuiltin(String) {
	const key = true ? String("Camera") : "";
	return MutNs[key];
}

function crossFunctionAccess() {
	const key = "Used";
	const first = CrossNs[key];
	function other() {
		return CrossNs[key];
	}
	return [first, other()];
}

it("should tree-shake unused namespace exports on same-function const computed member access", () => {
	expect(renderIcon(true)).toEqual(["camera-icon", "edit-icon", "vnode-hook"]);
	expect(Icons.ExportChecks).toEqual({
		usedCamera: true,
		usedEdit: true,
		usedHook: true,
		usedUnusedIcon: false,
	});
});

it("should only optimize within the same function scope and fall back across inner functions", () => {
	expect(crossFunctionAccess()).toEqual(["used-val", "used-val"]);
	expect(CrossNs.CrossChecks).toEqual({
		usedUsed: true,
		usedAlsoKept: true,
	});
});

it("should evaluate `localConst in Namespace` without materializing unused exports", () => {
	const prefix = "onVnode";
	const localHook = `${prefix}BeforeMount`;
	const missingHook = `${prefix}MissingHook`;
	let hit = false;
	if (localHook in VueNs) {
		hit = true;
	}
	if (missingHook in VueNs) {
		throw new Error("unreachable missing export branch");
	}
	expect(TOP_IN_HIT).toBe(true);
	expect(TOP_MISSING_IN_HIT).toBe(false);
	expect(hit).toBe(true);
	expect(VueNs.VueChecks.usedUnusedVueExport).toBe(false);
});

it("should respect block-scoped lexical shadowing", () => {
	const key = "Outer";
	let value;
	{
		const key = "Inner";
		value = ShadowNs[key];
	}
	void key;
	expect(value).toBe("inner");
	expect(ShadowNs.ShadowChecks).toEqual({
		usedOuter: false,
		usedInner: true,
	});
});

it("should not fold mutated let, shadowed builtins in branches, or TDZ accesses", () => {
	let key = "a";
	key = "b";
	expect(MutNs[key]).toBe(2);
	expect(renderWithShadowedBuiltin(() => "b")).toBe(2);
	expect(topLevelSwitchTdzError).toBeInstanceOf(ReferenceError);

	expect(() => {
		// @ts-ignore TDZ access before const initialization
		const v = MutNs[tdzKey];
		const tdzKey = "a";
		return v;
	}).toThrow(ReferenceError);

	expect(() => {
		const branch = 2;
		switch (branch) {
			case 1:
				const switchKey = "a";
				return MutNs[switchKey];
			case 2:
				// @ts-ignore unbraced switch-case TDZ across cases
				return MutNs[switchKey];
		}
	}).toThrow(ReferenceError);

	expect(() => {
		function runHoistedTdz() {
			readBeforeInit();
			const hoistedKey = "a";
			function readBeforeInit() {
				return MutNs[hoistedKey];
			}
		}
		return runHoistedTdz();
	}).toThrow(ReferenceError);
});

it("should not fold bindings shadowed by direct eval and should cap oversized string propagation", () => {
	expect(readViaDirectEval()).toBe(2);

	function readOversizedKey() {
		const s0 = "0123456789abcdef";
		const s1 = s0 + s0;
		const s2 = s1 + s1;
		const s3 = s2 + s2;
		const s4 = s3 + s3;
		const s5 = s4 + s4;
		return MutNs[s5];
	}
	expect(readOversizedKey()).toBeUndefined();
});

it("should track computed const member access on dynamic imports and preserve InnerGraph for call/free member chains", async () => {
	const asyncKey = `${"Async"}Camera`;
	const checkKey = "AsyncChecks";
	const mod = await import("./async-icons");
	expect(mod[asyncKey]).toBe("async-camera");
	expect(mod[checkKey]).toEqual({
		usedAsyncCamera: true,
		usedUnusedAsyncIcon: false,
	});

	expect(callMemberValue).toBe("factory-camera");

	const globalPropKey = `${"rt_"}value`;
	globalThis.rt_value = "kept";
	expect(globalThis[globalPropKey]).toBe("kept");
	delete globalThis.rt_value;
});
