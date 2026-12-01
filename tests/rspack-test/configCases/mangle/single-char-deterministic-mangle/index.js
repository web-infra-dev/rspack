import { demoModuleId as demoId1, aaaaa as a1 } from "./demo?1";
import {
	demoModuleId as demoId2,
	aaaaa as a2,
	aaaaa1,
	aaaaa2
} from "./demo?2";
import {
	smallModuleId,
	id,
	fn,
	in as kwIn,
	alpha,
	beta,
	gamma
} from "./small";

it("should mangle exports to single char and keep mangled names identical regardless of usage", () => {
	expect(a1()).toBe(11);
	expect(a2()).toBe(11);
	expect(aaaaa1()).toBe(12);
	expect(aaaaa2()).toBe(13);

	const exports1 = require.cache[demoId1].exports;
	const exports2 = require.cache[demoId2].exports;
	const keys1 = Object.keys(exports1);
	const keys2 = Object.keys(exports2);

	expect(keys1.length).toBe(2);
	expect(keys2.length).toBe(4);
	expect(keys1.every(k => k.length === 1)).toBe(true);
	expect(keys2.every(k => k.length === 1)).toBe(true);

	const aaaaaKey1 = keys1.find(k => typeof exports1[k] === "function");
	const aaaaaKey2 = keys2.find(
		k => typeof exports2[k] === "function" && exports2[k]() === 11
	);
	expect(aaaaaKey1).toBe(aaaaaKey2);
});

it("should mangle multiple used exports (including 2-char names and keywords) to single chars", () => {
	expect(id()).toBe("id");
	expect(fn()).toBe("fn");
	expect(kwIn()).toBe("in");
	expect(alpha()).toBe("alpha");
	expect(beta()).toBe("beta");
	expect(gamma()).toBe("gamma");
	const keys = Object.keys(require.cache[smallModuleId].exports);
	expect(keys.length).toBe(7);
	expect(keys.every(k => k.length === 1)).toBe(true);
});
