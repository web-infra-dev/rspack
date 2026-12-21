import regexp, { loaderRequest, resource } from './#.my';

it("should load regexp correctly", () => {
	expect(regexp.test("1")).toBe(false);
	expect(regexp.test("a")).toBe(true);
});

it("should escape hashes in paths and queries and preserve the fragment", () => {
	expect(resource.endsWith("\0#.my?x\0#y#fragment#tail")).toBe(true);
	expect(loaderRequest).toContain("regexp-\u200b#-loader");
});
