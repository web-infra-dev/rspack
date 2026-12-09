import fs from "fs";
import path from "path";
it("should generate async chunk", async function () {
	import("./two");
	let chunks = fs.readdirSync(path.resolve(__dirname, "chunks"));
	expect(chunks).toEqual([expect.stringMatching(/^async-[a-z0-9]+\.[0-9a-z]{8}\.js$/)]);
});
