import fs from "fs";
import path from "path";

const read = dir => {
	const chunks = {};
	for (const file of fs.readdirSync(path.join(__dirname, dir))) {
		const [name] = file.split("-");
		chunks[name] = {
			file,
			content: fs.readFileSync(path.join(__dirname, dir, file), "utf-8")
		};
	}
	return chunks;
};

const one = read("one");
const two = read("two");

it("should rename the chunks importing a renamed chunk", () => {
	expect(Object.keys(one).sort()).toEqual([
		"circular",
		"importer",
		"main",
		"unrelated",
		"value"
	]);

	// value <- circular <-> importer <- main
	for (const name of ["value", "circular", "importer", "main"]) {
		expect(two[name].content).not.toBe(one[name].content);
		expect(two[name].file).not.toBe(one[name].file);
	}
});

it("should keep the filename of the other chunks", () => {
	expect(two.unrelated).toEqual(one.unrelated);
});

it("should import the final filenames", () => {
	for (const chunks of [one, two]) {
		const files = Object.values(chunks).map(({ file }) => `./${file}`);
		for (const { content } of Object.values(chunks)) {
			expect(content).not.toContain("__RSPACK_ESM_CHUNK_");
			for (const [, request] of content.matchAll(/from "(.+?)"/g)) {
				expect(files).toContain(request);
			}
		}
	}
});
