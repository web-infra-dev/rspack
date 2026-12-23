import * as a from "./a.js";
import * as b from "./b.js";

it("should report conflicting bindings even when the first star closes a cycle", () => {
	expect(a.value).toBe(1);
	expect(b.value).toBe(2);
});
