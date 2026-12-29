import { a, obj } from "./module.mjs";

it("should reject writes to imported bindings at compile time", () => {
	expect(() => require("./invalid.mjs")).toThrow(/Cannot assign to import/);
});

let local = a;
it("should skip writes to imports in branches removed by the parser", () => {
	if (false) {
		a = 2;
	} else {
		local = 2;
	}
	expect(local).toBe(2);
	expect(a).toBe(1);
});

it("should allow writes to shadowed bindings and properties of imported objects", () => {
	function update(a) {
		a = 2;
		return a;
	}
	obj.value = update(a);
	expect(obj.value).toBe(2);
	expect(a).toBe(1);
});
