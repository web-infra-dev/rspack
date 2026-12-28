const { execFileSync } = require("node:child_process");
const fs = require("node:fs");
const path = require("node:path");
const { pathToFileURL } = require("node:url");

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

function runEsm(code) {
	const stdout = execFileSync(
		process.execPath,
		["--input-type=module", "-e", code],
		{ encoding: "utf-8" },
	);
	return JSON.parse(stdout);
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

for (const dir of ["side-effect-false", "side-effect-true"]) {
	it(`should preserve bare import order in shared chunk for side-effectful export * (${dir})`, () => {
		const files = readDirFiles(dir);
		expect(
			countOccurrences(
				files["index.mjs"],
				'export * from "../fixtures/side-effect-pkg.mjs";',
			),
		).toBe(1);

		const nonEntryFiles = Object.entries(files).filter(
			([name]) => name !== "index.mjs",
		);
		for (const [name, content] of nonEntryFiles) {
			expect(
				countOccurrences(
					content,
					'export * from "../fixtures/side-effect-pkg.mjs";',
				),
				`${name} should not re-export side-effect-pkg`,
			).toBe(0);
		}

		const sharedChunk = nonEntryFiles.find(([, content]) =>
			content.includes('import "../fixtures/other-pkg.mjs";'),
		);
		expect(sharedChunk).toBeDefined();
		const [, sharedContent] = sharedChunk;
		const otherPos = sharedContent.indexOf('import "../fixtures/other-pkg.mjs";');
		const pkgPos = sharedContent.indexOf(
			'import "../fixtures/side-effect-pkg.mjs";',
		);
		expect(otherPos).toBeGreaterThanOrEqual(0);
		expect(pkgPos).toBeGreaterThan(otherPos);

		const bUrl = pathToFileURL(path.resolve(__dirname, dir, "b.mjs")).href;
		const bRes = runEsm(`
			const mod = await import(${JSON.stringify(bUrl)});
			console.log(JSON.stringify({ b: mod.b, order: globalThis.__order }));
		`);
		expect(bRes).toEqual({ b: true, order: ["other", "external-pkg"] });

		const indexUrl = pathToFileURL(
			path.resolve(__dirname, dir, "index.mjs"),
		).href;
		const indexRes = runEsm(`
			const mod = await import(${JSON.stringify(indexUrl)});
			console.log(JSON.stringify({ x: mod.x, fromPkg: mod.fromPkg, order: globalThis.__order }));
		`);
		expect(indexRes).toEqual({
			x: true,
			fromPkg: "ok",
			order: ["other", "external-pkg"],
		});
	});
}

it('should preserve public export * with library.type: "module" when another entry imports * as ns', () => {
	const files = readDirFiles("module-lib");
	expect(
		countOccurrences(files["a.mjs"], 'export * from "../fixtures/live-pkg.mjs";'),
	).toBe(1);
	expect(
		countOccurrences(files["b.mjs"], 'export * from "../fixtures/live-pkg.mjs";'),
	).toBe(0);

	const aUrl = pathToFileURL(
		path.resolve(__dirname, "module-lib", "a.mjs"),
	).href;
	const aRes = runEsm(`
		const a = await import(${JSON.stringify(aUrl)});
		const before = a.value;
		a.change();
		console.log(JSON.stringify({ x: a.x, before, after: a.value, keys: Object.keys(a).sort() }));
	`);
	expect(aRes).toEqual({
		x: 1,
		before: 1,
		after: 2,
		keys: ["change", "value", "x"],
	});

	const bUrl = pathToFileURL(
		path.resolve(__dirname, "module-lib", "b.mjs"),
	).href;
	const bRes = runEsm(`
		const b = await import(${JSON.stringify(bUrl)});
		console.log(JSON.stringify({ keys: [...b.keys].sort(), ownExports: Object.keys(b).sort() }));
	`);
	expect(bRes).toEqual({
		keys: ["change", "value", "x"],
		ownExports: ["keys"],
	});
});

for (const dir of ["live-false", "live-true"]) {
	it(`should preserve live bindings on modern-module export * when another entry imports a named export (${dir})`, () => {
		const files = readDirFiles(dir);
		expect(
			countOccurrences(
				files["a.mjs"],
				'export * from "../fixtures/live-pkg.mjs";',
			),
		).toBe(1);
		expect(files["a.mjs"]).not.toMatch(/\bvar\s+value\s*=/);

		const aUrl = pathToFileURL(path.resolve(__dirname, dir, "a.mjs")).href;
		const bUrl = pathToFileURL(path.resolve(__dirname, dir, "b.mjs")).href;
		const res = runEsm(`
			const a = await import(${JSON.stringify(aUrl)});
			const b = await import(${JSON.stringify(bUrl)});
			const before = { a: a.value, b: b.read() };
			a.change();
			const after = { a: a.value, b: b.read() };
			console.log(JSON.stringify({ before, after }));
		`);
		expect(res).toEqual({
			before: { a: 1, b: 1 },
			after: { a: 2, b: 2 },
		});
	});
}
