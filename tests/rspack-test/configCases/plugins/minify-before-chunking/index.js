import { mapped } from "./mapped";

const fs = require("node:fs");
const path = require("node:path");
const { SourceMapConsumer } = require("source-map");

it("executes minified ESM and CommonJS factories", () => {
	Reflect.set(globalThis, "__factoryFixtureValue", 42);
	expect(mapped()).toBe(42);
	expect(__webpack_public_path__).toBe(EXPECTED_PUBLIC_PATH);
	expect(require("./mapped").text).toBe(String.fromCharCode(0x4e2d, 0x6587));
	expect(require("./sloppy.cjs")).toBe(globalThis);
	if (ASSET_REPLACED) {
		expect(globalThis.__replacementRan).toBe(true);
		delete globalThis.__replacementRan;
	}
	Reflect.deleteProperty(globalThis, "__factoryFixtureValue");
});

it("minifies each factory and falls back for replaced assets", async () => {
	const bundlePath = path.join(__dirname, BUNDLE_FILENAME);
	const code = fs.readFileSync(bundlePath, "utf8");
	expect(code).not.toMatch(/throw\s+new Error\(["']unreachable code in a module factory/);
	expect(code).not.toMatch(/__rspack_factory__=\{/);
	if (ASCII_ONLY) expect(Buffer.byteLength(code)).toBe(code.length);
	const runtimeComment = /^\/\/ The module cache$/m;
	if (EXPECT_WHOLE_ASSET || globalThis.__RSPACK_TEST_RUNTIME_MODE_RSPACK) {
		expect(code).not.toMatch(runtimeComment);
	} else {
		expect(code).toMatch(runtimeComment);
	}
	if (SOURCE_MAP) {
		const map = JSON.parse(fs.readFileSync(bundlePath + ".map", "utf8"));
		const offset = code.search(/\bglobalThis\.__factoryFixtureValue\b/);
		expect(offset).toBeGreaterThanOrEqual(0);
		const lines = code.slice(0, offset + "globalThis.".length).split("\n");
		const consumer = await new SourceMapConsumer(map);
		try {
			const position = consumer.originalPositionFor({
				line: lines.length,
				column: lines[lines.length - 1].length,
			});
			expect(position.source).toMatch(/mapped\.js$/);
			expect(position.line).toBe(3);
		} finally {
			consumer.destroy();
		}
	}
});
