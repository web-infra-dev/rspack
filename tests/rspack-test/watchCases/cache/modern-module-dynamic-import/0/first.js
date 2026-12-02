const [ns] = await Promise.all([import(/* webpackChunkName: "shared" */ "./a.js")]);

it("reads the first module after the shared chunk's namespace layout changes", () => {
	expect(ns.longKeyOne).toBe(33);
});

export {};
