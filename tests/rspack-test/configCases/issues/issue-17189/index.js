const fs = require("node:fs");

const loadDoc = id => import(`./docs/${id}.json`);

it("should resolve lazy context imports without emitting async chunks", async () => {
	expect((await loadDoc(1)).default).toEqual({ id: 1 });
	expect((await loadDoc(2)).default).toEqual({ id: 2 });
	await expect(loadDoc(3)).rejects.toMatchObject({ code: "MODULE_NOT_FOUND" });
	expect(fs.readdirSync(__dirname).filter(file => file.endsWith(".js"))).toEqual([
		"bundle0.js"
	]);
});
