import { spawnSync } from "child_process";
import path from "path";

const run = (name) => {
	const file = path.resolve(__dirname, `${name}.js`);
	const script = `process.on("unhandledRejection", (err) => console.log("unhandled: " + err.message)); require(${JSON.stringify(file)});`;
	return spawnSync(process.execPath, ["-e", script], { encoding: "utf-8" }).stdout.trim().split("\n");
};

it("should report the error of an entry in a cycle", () => {
	expect(run("entry")).toEqual(["unhandled: failed"]);
});

it("should report the error of another module in the cycle of the entry", () => {
	expect(run("member")).toEqual(["unhandled: failed"]);
});

it("should report the error once when the entry is outside the cycle", () => {
	expect(run("outside")).toEqual(["unhandled: failed"]);
});

it("should not report an error that is caught", () => {
	expect(run("dynamic-import")).toEqual(["caught: failed"]);
});
