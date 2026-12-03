const [ns] = await Promise.all([import(/* webpackChunkName: "shared" */ "./b.js")]);

it("reads the second module across namespace layouts", () => {
	expect(ns.longKeyTwo).toBe(45);
});

export {};
