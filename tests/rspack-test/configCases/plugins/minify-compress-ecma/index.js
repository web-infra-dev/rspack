import fs from "fs";
import path from "path";

it("should inherit target ecma in default compress options", () => {
	const defaultEs2022 = fs.readFileSync(
		path.join(__dirname, "default-es2022.js"),
		"utf-8"
	);
	expect(defaultEs2022).toContain("catch{");
	expect(defaultEs2022).not.toContain("catch(");

	const compressTrueEs2022 = fs.readFileSync(
		path.join(__dirname, "compress-true-es2022.js"),
		"utf-8"
	);
	expect(compressTrueEs2022).toContain("catch{");
	expect(compressTrueEs2022).not.toContain("catch(");

	const customCompressObj = fs.readFileSync(
		path.join(__dirname, "custom-compress-es2022.js"),
		"utf-8"
	);
	expect(customCompressObj).toContain("catch{");
	expect(customCompressObj).toContain("()=>");
	expect(customCompressObj).not.toContain("console.log");

	const overrideMinimizerEcma2022 = fs.readFileSync(
		path.join(__dirname, "override-minimizer-ecma-2022.js"),
		"utf-8"
	);
	expect(overrideMinimizerEcma2022).toContain("catch{");
	expect(overrideMinimizerEcma2022).not.toContain("catch(");

	const overrideEs5 = fs.readFileSync(
		path.join(__dirname, "override-compress-es5.js"),
		"utf-8"
	);
	expect(overrideEs5).toContain("catch(");
	expect(overrideEs5).not.toContain("catch{");
	expect(overrideEs5).not.toContain("()=>");

	const targetEs5 = fs.readFileSync(
		path.join(__dirname, "target-es5.js"),
		"utf-8"
	);
	expect(targetEs5).toContain("catch(");
	expect(targetEs5).not.toContain("catch{");
});
