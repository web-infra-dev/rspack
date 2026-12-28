import * as values from "./values";
import { read, readWithShadow } from "./reader";

it("resolves repeated imports in the module that generated each reference", () => {
	expect(values.receiver()).toBe(values);
	expect(read()).toEqual(["from values", undefined, "from values"]);
	expect(values["special-name"]).toBe("from values");
});

it("keeps imports separate from user bindings and globals resembling module references", () => {
	expect(readWithShadow({ _: "local" })).toEqual(["from values", "local"]);
	expect(typeof __rspack_module_ref0__).toBe("undefined");
	expect(typeof __rspack_module_ref_0123456789abcdef_0__).toBe("undefined");
});
