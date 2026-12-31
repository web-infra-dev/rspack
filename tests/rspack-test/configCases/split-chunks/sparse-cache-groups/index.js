it("combines fractional sizes in a sparse group alongside a dense group", () => {
	expect(require("./one.txt")).toMatch(/^data:/);
	expect(require("./two.txt")).toMatch(/^data:/);

	const chunks = name =>
		__STATS__.modules.find(m => m.name === "./" + name).chunks;
	const pair = chunks("two.txt");
	expect(pair).toHaveLength(1);
	expect([...chunks("one.txt")].sort()).toEqual([...pair, "c"].sort());
	for (const name of ["c", "d", "e"]) {
		expect(chunks(name + ".txt")).toEqual([name]);
	}

	const shared = chunks("m0.js");
	expect(shared).toHaveLength(1);
	expect(shared).not.toEqual(pair);
	for (let i = 1; i < 4; i++) {
		expect(chunks("m" + i + ".js")).toEqual(shared);
	}
	expect([...chunks("m4.js")].sort()).toEqual(["c", "d"]);
});
