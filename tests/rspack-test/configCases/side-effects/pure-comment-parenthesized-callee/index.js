import "./call";
import "./identifier";
import "./member";
import "./exported";
import "./outer";
import "./both";
import { used } from "./inner-graph";

it("should not apply a pure comment inside a parenthesized callee to the outer call", () => {
	expect(globalThis.pureCommentCallee).toEqual([
		"call",
		"identifier",
		"member",
		"exported",
		"dependency"
	]);
	expect(used()).toBe(1);
});

it("should still apply a pure comment before the whole call", () => {
	expect(__webpack_modules__["./outer.js"]).toBeUndefined();
	expect(__webpack_modules__["./both.js"]).toBeUndefined();
});
