const fs = require("fs");
const path = require("path");
const { execFileSync } = require("child_process");

it("should emit a runnable native executable built by cargo", () => {
	const descriptor = JSON.parse(
		fs.readFileSync(path.join(__dirname, "greeter.native.json"), "utf-8")
	);
	expect(descriptor.profile).toBe("debug");
	expect(descriptor.os).toBeTruthy();
	expect(descriptor.arch).toBeTruthy();

	const executable = path.join(__dirname, descriptor.executable);
	expect(execFileSync(executable, ["rspack"], { encoding: "utf-8" })).toBe(
		"hello rspack from rust\n"
	);
});
