const fs = require("fs");
const path = require("path");
const { execFileSync } = require("child_process");
const other = require("./other");

const greet = () => {
	const descriptor = JSON.parse(
		fs.readFileSync(path.join(__dirname, "greeter.native.json"), "utf-8")
	);
	return execFileSync(path.join(__dirname, descriptor.executable), ["rspack"], {
		encoding: "utf-8"
	});
};

it("should rebuild the native executable when its sources change", () => {
	switch (WATCH_STEP) {
		case "0":
			expect(greet()).toBe("hello rspack from rust\n");
			break;
		case "1":
			expect(greet()).toBe("hi rspack from rust\n");
			break;
		case "2":
			expect(other).toBe(2);
			expect(greet()).toBe("hi rspack from rust\n");
			break;
		case "3":
			break;
		case "4":
			expect(greet()).toBe("hey rspack from rust\n");
			break;
	}
});
