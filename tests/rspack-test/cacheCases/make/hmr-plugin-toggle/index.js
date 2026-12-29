import cjs from "./cjs";
import { esm } from "./esm";
import "./leaf";

it("should not reuse modules parsed with a different HMR state", async () => {
	const hot = COMPILER_INDEX !== 1;

	// The HMR parser replaces the requests of accept and decline with module ids
	expect(cjs.toString().includes('"./leaf.js"')).toBe(hot);
	expect(esm.toString().includes('"./leaf.js"')).toBe(hot);
	cjs();
	esm();

	if (COMPILER_INDEX < 2) await NEXT_START();
});
