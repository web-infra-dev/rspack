it("should exist request, rawRequest, and userRequest", async () => {
	const result = require("./a");
	const { request, userRequest, rawRequest } = result;
	expect(request.endsWith("a.js")).toBe(true);
	expect(userRequest.endsWith("a.js")).toBe(true);
	expect(rawRequest).toBe("./a");
});

it("keeps the inline loader separate from a rule using the same loader", () => {
	const { rawRequest, userRequest, request } =
		require("./a.js!=!./my-loader.mjs?inline!./a.js?raw#part");
	expect(rawRequest).toBe("./a.js!=!./my-loader.mjs?inline!./a.js?raw#part");
	const [configured, inline, resource] = request.split("!");
	expect(configured.endsWith("my-loader.mjs")).toBe(true);
	expect(inline).toBe(configured + "?inline");
	expect(resource.endsWith("a.js?raw#part")).toBe(true);
	expect(userRequest).toBe(
		resource.split("?")[0] + "!=!" + inline + "!" + resource
	);
});
