import * as autoExports from "./auto.js";
import * as strictExports from "./strict.mjs";

it("should use the reexporting module's interop rules for the same CommonJS source", () => {
	// Read both namespaces so the optimizer keeps the reexport getters.
	const auto = { ...autoExports };
	const strict = { ...strictExports };
	expect(auto.value).toBe("inner");
	expect(auto.ns.default).toBe(auto.value);
	expect(strict.value).toBe(auto.ns);
	expect(strict.ns.default).toBe(strict.value);
	expect(strict.value.default).toBe("inner");
	expect(auto.alias).toBe("named");
	expect(strict.alias).toBe("named");
});
