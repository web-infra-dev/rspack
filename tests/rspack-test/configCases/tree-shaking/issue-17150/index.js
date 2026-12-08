import { b, sym, p, C, effects } from "./mod";

const results = [];

try {
	const u = b + 1;
	results.push("no-throw");
} catch (e) {
	results.push(e.name);
}

try {
	const u = "" + sym;
	results.push("no-throw");
} catch (e) {
	results.push(e.name);
}

try {
	const u = {} instanceof C;
	results.push("no-throw");
} catch (e) {
	results.push(e.name);
}

try {
	const u = "x" in p;
	results.push("no-throw");
} catch (e) {
	results.push(e.name);
}

it("should keep unused binary expressions that can throw or run user code", () => {
	expect(results).toEqual(["TypeError", "TypeError", "no-throw", "TypeError"]);
	expect(effects).toEqual(["hasInstance"]);
});
