const fs = __non_webpack_require__('fs');
const { fileURLToPath } = __non_webpack_require__('url');

it('should evaluate `typeof import.meta.resolve` to "function"', () => {
	expect(typeof import.meta.resolve).toBe("function");
});

it("should evaluate `import.meta.resolve` as a truthy expression", () => {
	let url;

	if (import.meta.resolve) {
		url = import.meta.resolve("./a.js");
	}

	expect(typeof url).toBe("string");
	expect(url).toMatch(/^file:\/\/.*\.js$/);
	expect(fs.readFileSync(fileURLToPath(url), "utf-8")).toContain('"a"');

	const ternaryUrl = import.meta.resolve
		? import.meta.resolve("./b.js")
		: null;

	expect(typeof ternaryUrl).toBe("string");
	expect(ternaryUrl).toMatch(/^file:\/\/.*\.js$/);
	expect(fs.readFileSync(fileURLToPath(ternaryUrl), "utf-8")).toContain('"b"');
});

it("should resolve statically analyzable string requests", () => {
	const aUrl = import.meta.resolve("./a.js");
	const bUrl = import.meta.resolve("./" + "b.js");
	const tplUrl = import.meta.resolve(`./${"a"}.js`);

	expect(fs.readFileSync(fileURLToPath(aUrl), "utf-8")).toContain('"a"');
	expect(fs.readFileSync(fileURLToPath(bUrl), "utf-8")).toContain('"b"');
	expect(fs.readFileSync(fileURLToPath(tplUrl), "utf-8")).toContain('"a"');
});

it("should resolve conditional static string requests", () => {
	const resolveCond = (flag) =>
		import.meta.resolve(flag ? "./a.js" : "./b.js");

	expect(fs.readFileSync(fileURLToPath(resolveCond(true)), "utf-8")).toContain(
		'"a"',
	);
	expect(fs.readFileSync(fileURLToPath(resolveCond(false)), "utf-8")).toContain(
		'"b"',
	);
});
