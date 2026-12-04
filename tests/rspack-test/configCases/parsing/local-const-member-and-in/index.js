import * as Icons from "./icons";
import * as VueNs from "./vue-ns";
import * as ShadowNs from "./shadow-ns";
import * as MutNs from "./mut-ns";
import { readViaDirectEval } from "./eval-mut";
import { metaId, metaLoaded } from "./cjs-meta";

const TOP_PREFIX = "onVnode";
const TOP_HOOK = `${TOP_PREFIX}BeforeMount`;
const MISSING_HOOK = `${TOP_PREFIX}MissingHook`;
const ASYNC_KEY = `${"Async"}Camera`;
const GLOBAL_PROP_KEY = `${"rt_"}value`;

function renderIcon() {
	const dynamicName = "Camera";
	const editKey = "Edit";
	const hookProp = TOP_HOOK;
	const deadBranch = false;
	if (deadBranch) {
		require("./non-existent-dead-branch-module");
	}
	return [Icons[dynamicName], Icons[editKey](), Icons[hookProp]];
}

it("should tree-shake unused namespace exports on local const computed member access", () => {
	expect(renderIcon()).toEqual(["camera-icon", "edit-icon", "vnode-hook"]);
	expect(Icons.ExportChecks).toEqual({
		usedCamera: true,
		usedEdit: true,
		usedHook: true,
		usedUnusedIcon: false,
	});
});

it("should evaluate `localConst in Namespace` without materializing unused exports", () => {
	const localHook = TOP_HOOK;
	let hit = false;
	if (localHook in VueNs) {
		hit = true;
	}
	if (MISSING_HOOK in VueNs) {
		throw new Error("unreachable missing export branch");
	}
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

it("should not fold mutated let or violate TDZ before initialization", () => {
	let key = "a";
	key = "b";
	expect(MutNs[key]).toBe(2);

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

it("should not fold bindings mutated by direct eval, should cap oversized string propagation, and should keep module metadata InnerGraph keys", () => {
	expect(readViaDirectEval()).toBe(2);
	expect(metaId).toBeDefined();
	expect(typeof metaLoaded).toBe("boolean");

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

it("should track computed const member access on dynamic imports while keeping InnerGraph dependencies", async () => {
	const checkKey = "AsyncChecks";
	const mod = await import("./async-icons");
	expect(mod[ASYNC_KEY]).toBe("async-camera");
	expect(mod[checkKey]).toEqual({
		usedAsyncCamera: true,
		usedUnusedAsyncIcon: false,
	});
});

it("should preserve InnerGraph usage for unhandled free member chains with computed const keys", () => {
	globalThis.rt_value = "kept";
	expect(globalThis[GLOBAL_PROP_KEY]).toBe("kept");
	delete globalThis.rt_value;
});
