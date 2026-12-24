it("should keep assignments to createRequire live", () => {
	const api = require("./install");
	expect(api.current).toBeNull();
	expect(api.alias).toBeNull();
	api.install();
	expect(api.current).toBe(require("node:module").createRequire);
	expect(api.alias).toBe(api.current);
});
