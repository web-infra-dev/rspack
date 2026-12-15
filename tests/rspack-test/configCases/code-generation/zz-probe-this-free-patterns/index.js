import { foo } from "./cjs-alias-var";
import { bar } from "./cjs-alias-arg";

it("this aliased through a variable", () => {
	expect(foo()).toBeUndefined();
});

it("this passed as an argument", () => {
	expect(bar()).toBeUndefined();
});
