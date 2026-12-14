var cjsRequire; // just to make it difficult
var cjsRequire = require, cjsRequire2 = typeof require !== "undefined" && require;

function test() {
	cjsRequire("./file");
}

function test2() {
	cjsRequire2("./file");
}

(function test3(cjsRequire3) {
	cjsRequire3("./file");
})(require);

test;
test2;
require;

it("should rewrite aliased require calls when requireAlias is true", function () {
	const fs = require("fs");
	const path = require("path");

	const content = fs.readFileSync(path.join(__dirname, "./bundle0.js"), "utf-8");
	const ok = "ok";

	const runtimeRequire = globalThis.__RSPACK_TEST_RUNTIME_MODE_RSPACK
		? "__rspack_context.r"
		: "__webpack_require__";
	const fileId = JSON.stringify(require.resolveWeak("./file"));
	const call = `${runtimeRequire}(${fileId});`;
	const normalized = content.replace(/\s+/g, " ");
	expect(normalized).toContain(`function test() { ${call} }`);
	expect(normalized).toContain(`function test2() { ${call} }`);
	expect(normalized).toContain(`function test3(cjsRequire3) { ${call} }`);
	expect(content).toContain(`var cjsRequire = undefined, cjsRequire2 = undefined;`);
	expect(content).toContain(`module.exports = "${ok}";`);
});
