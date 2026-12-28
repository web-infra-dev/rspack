const fs = require("node:fs");
const path = require("node:path");

function readDirFiles(dir) {
	const fullDir = path.resolve(__dirname, dir);
	const files = {};
	for (const name of fs.readdirSync(fullDir)) {
		if (name.endsWith(".mjs")) {
			files[name] = fs.readFileSync(path.join(fullDir, name), "utf-8");
		}
	}
	return files;
}

function countOccurrences(text, needle) {
	return text.split(needle).length - 1;
}

for (const dir of ["extracted-false", "extracted-true"]) {
	it(`should preserve external export * on extracted entry facade (${dir})`, () => {
		const files = readDirFiles(dir);
		const entryContent = files["index.mjs"];
		expect(entryContent).toBeDefined();
		expect(countOccurrences(entryContent, 'export * from "external-pkg";')).toBe(1);
		expect(entryContent).toMatch(/export \{ Sub, x \} from "\.\/[^"]+\.mjs";/);

		const nonEntryFiles = Object.entries(files).filter(
			([name]) => name !== "index.mjs",
		);
		expect(nonEntryFiles.length).toBeGreaterThanOrEqual(3);
		for (const [name, content] of nonEntryFiles) {
			expect(
				countOccurrences(content, 'export * from "external-pkg";'),
				`${name} should not re-export external-pkg`,
			).toBe(0);
		}
	});
}

it("should emit export * once when entry module is not extracted", () => {
	const files = readDirFiles("single");
	const entryContent = files["index.mjs"];
	expect(entryContent).toBeDefined();
	expect(countOccurrences(entryContent, 'export * from "external-pkg";')).toBe(1);
});

it("should preserve multiple external export * on wrapped extracted entry", () => {
	const files = readDirFiles("wrapped");
	const entryContent = files["wrapped.mjs"];
	expect(entryContent).toBeDefined();
	expect(countOccurrences(entryContent, 'export * from "external-pkg";')).toBe(1);
	expect(countOccurrences(entryContent, 'export * from "external-pkg-2";')).toBe(1);

	for (const [name, content] of Object.entries(files)) {
		if (name === "wrapped.mjs") continue;
		expect(countOccurrences(content, 'export * from "external-pkg";')).toBe(0);
		expect(countOccurrences(content, 'export * from "external-pkg-2";')).toBe(0);
	}
});

it("should preserve transitive external export * through another entry module", () => {
	const files = readDirFiles("transitive");
	expect(countOccurrences(files["a.mjs"], 'export * from "external-pkg";')).toBe(1);
	expect(countOccurrences(files["b.mjs"], 'export * from "external-pkg";')).toBe(1);

	for (const [name, content] of Object.entries(files)) {
		if (name === "a.mjs" || name === "b.mjs") continue;
		expect(countOccurrences(content, 'export * from "external-pkg";')).toBe(0);
	}
});

it("should preserve external export * on all entrypoints sharing one entry module", () => {
	const files = readDirFiles("shared-entry-module");
	expect(countOccurrences(files["dupA.mjs"], 'export * from "external-pkg";')).toBe(1);
	expect(countOccurrences(files["dupB.mjs"], 'export * from "external-pkg";')).toBe(1);

	for (const [name, content] of Object.entries(files)) {
		if (name === "dupA.mjs" || name === "dupB.mjs") continue;
		expect(countOccurrences(content, 'export * from "external-pkg";')).toBe(0);
	}
});
