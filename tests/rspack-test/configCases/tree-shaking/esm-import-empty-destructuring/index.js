import { helper } from "./reexport";
import { value } from "./value";

it("should keep a re-exported import that is only destructured by an empty pattern", () => {
	const {} = helper;
	expect(globalThis.__rspack_empty_destructuring_reexport__).toBe(true);
	delete globalThis.__rspack_empty_destructuring_reexport__;
});

it("should keep an import that is only destructured by an empty pattern", () => {
	const {} = value;
});
