it("should resolve asset/resource URLs in CSS text exports loaded via importModule", () => {
	expect(css).toContain(`url("${expectedPrefix}assets/icon.svg")`);
	expect(css).toContain(`url("${expectedPrefix}assets/nested.svg")`);
});
