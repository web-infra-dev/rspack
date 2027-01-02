import path from "node:path";
import vendor from "./vendor.js";

it("should inherit the resource drive only for Windows paths without a prefix", () => {
	const { resource, sources } = vendor;
	const rooted = source => process.platform === "win32"
		? path.resolve(path.dirname(resource), source)
		: source;
	expect(sources).toEqual([
		rooted("\\src\\first.ts"),
		rooted("/src/second.ts"),
		"E:/src/third.ts",
		"\\\\server\\share\\fourth.ts",
		"//cdn.example.com/fifth.ts"
	]);
});
