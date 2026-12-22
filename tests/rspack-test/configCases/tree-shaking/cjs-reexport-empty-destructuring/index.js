import { helper } from "./export-require";
import * as moduleExports from "./module-exports";
import { other } from "./unused-reexport";

it("should keep the imports of a side-effects-free module whose CommonJS re-export is only destructured by an empty pattern", () => {
	const {} = helper;
	expect(globalThis.__rspack_cjs_reexport_export_require__).toBe("export-require");
	delete globalThis.__rspack_cjs_reexport_export_require__;
});

it("should keep the imports of a side-effects-free module behind module.exports = require() that is only destructured by an empty pattern", () => {
	const {} = moduleExports;
	expect(globalThis.__rspack_cjs_reexport_module_exports__).toBe("module-exports");
	delete globalThis.__rspack_cjs_reexport_module_exports__;
});

it("should keep the imports of a side-effects-free module required by an unused CommonJS re-export", () => {
	expect(other).toBe("other");
	expect(globalThis.__rspack_cjs_reexport_unused_reexport__).toBe("unused-reexport");
	delete globalThis.__rspack_cjs_reexport_unused_reexport__;
});
