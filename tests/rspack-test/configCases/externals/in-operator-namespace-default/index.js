import * as api from "fs";
import { existsSync } from "fs";

it("should not import a missing name by an `in` check that does not run", () => {
	const isNew = typeof existsSync !== "function";

	expect(isNew && "flag" in api.default.missing).toBe(false);
});
