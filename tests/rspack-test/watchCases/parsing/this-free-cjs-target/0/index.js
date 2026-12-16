import { direct } from "./direct";
import { callReexported } from "./calls";

const callDirect = () => direct();

it("should update direct and re-exported calls when their targets start reading this", () => {
	const source = require("fs").readFileSync(__filename, "utf-8");
	expect(/CONCATENATED MODULE: \.\/calls\.js/.test(source)).toBe(
		__filename.endsWith("concatenated.js")
	);
	for (const call of [callDirect, callReexported]) {
		const code = call.toString();
		expect(call(), code).toBe(WATCH_STEP === "0" ? "free" : "undefined");
		expect(/\(0,/.test(code), code).toBe(WATCH_STEP === "1");
	}
});
