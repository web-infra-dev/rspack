import fs from "fs";

const obj = true;
let topLevel = "start";
switch (obj) {
	case true: {
		topLevel = "true";
		break;
	}
	case false: {
		require("./non-existent-module");
	}
}

let topLevelLoop = 0;
for (const item of [1, 2]) {
	topLevelLoop += item;
	break;
	require("./non-existent-module");
}

const shadowed = 1;

let topLevelDefineSwitch = "start";
switch (SWITCH_DISCRIMINANT) {
	case 2:
		const SWITCH_DISCRIMINANT = 2;
		require("./non-existent-module");
		topLevelDefineSwitch = "wrong";
		break;
	case 1:
		topLevelDefineSwitch = "right";
		break;
}

it("should evaluate discriminant outside the switch scope", () => {
	expect(topLevelDefineSwitch).toBe("right");
});

it("should eliminate unreachable cases of a top level constant switch", () => {
	expect(topLevel).toBe("true");
});

it("should eliminate statements after a top level break", () => {
	expect(topLevelLoop).toBe(1);
});

it("should evaluate case tests in the scope of the switch", () => {
	let result = [];
	switch (shadowed) {
		case shadowed:
			result.push("shadowed");
			break;
		default:
			result.push("default");
			function shadowed() {}
	}
	expect(result).toEqual(["default"]);
});

it("should eliminate cases after a matched case that breaks", () => {
	let result = [];
	switch ("b") {
		case "a":
			require("./non-existent-module");
			result.push("a");
			break;
		case "b":
			result.push("b");
			break;
		case "c":
			require("./non-existent-module");
			result.push("c");
	}
	expect(result).toEqual(["b"]);
});

it("should keep cases reached by fall-through", () => {
	let result = [];
	switch (1) {
		case 0:
			require("./non-existent-module");
		case 1:
			result.push(1);
		case 2:
			result.push(2);
		case 3: {
			result.push(3);
			break;
		}
		case 4:
			require("./non-existent-module");
	}
	expect(result).toEqual([1, 2, 3]);
});

it("should enter the default case when no case matches", () => {
	let result = [];
	switch (process.env.NODE_ENV) {
		case "development":
			require("./non-existent-module");
			break;
		default:
			result.push("default");
		case "test":
			result.push("test");
			break;
		case "none":
			require("./non-existent-module");
	}
	expect(result).toEqual(["default", "test"]);
});

it("should eliminate every case when nothing matches and there is no default", () => {
	let result = "start";
	switch (null) {
		case undefined:
			require("./non-existent-module");
		case 0:
			require("./non-existent-module");
			result = "case";
	}
	expect(result).toBe("start");
});

it("should stop fall-through after return and throw", () => {
	const f = () => {
		switch (2) {
			case 2:
				return "returned";
			case 3:
				require("./non-existent-module");
		}
		return "after";
	};
	expect(f()).toBe("returned");

	const g = () => {
		switch (2) {
			case 2:
				throw new Error("thrown");
			case 3:
				require("./non-existent-module");
		}
	};
	expect(g).toThrow("thrown");
});

it("should keep the next case when the break is conditional", () => {
	const f = flag => {
		let result = [];
		switch (1) {
			case 1:
				result.push(1);
				if (flag) break;
			case 2:
				result.push(2);
		}
		return result;
	};
	expect(f(true)).toEqual([1]);
	expect(f(false)).toEqual([1, 2]);
});

it("should keep the next case when the break targets a nested loop or label", () => {
	let result = [];
	switch (1) {
		case 1:
			for (;;) {
				break;
			}
			result.push("loop");
			inner: {
				break inner;
			}
			result.push("label");
		case 2:
			result.push(2);
	}
	expect(result).toEqual(["loop", "label", 2]);
});

it("should keep every case when a test before the match is not constant", () => {
	const value = Math.random() < 2 ? 1 : 0;
	let result = [];
	switch (1) {
		case value:
			result.push("value");
			break;
		case 1:
			result.push(1);
			break;
	}
	expect(result).toEqual(["value"]);
});

it("should keep hoisted declarations from unreachable cases", () => {
	let result;
	switch (1) {
		case 0:
			var hoisted = require("./non-existent-module");
			function declared() {
				return "declared";
			}
		case 1:
			result = declared();
	}
	expect(result).toBe("declared");
	expect(hoisted).toBeUndefined();
});

it("should eliminate statements after break", () => {
	let result = [];
	switch (Math.random() > 2 ? 0 : 1) {
		case 1:
			result.push(1);
			break;
			require("./non-existent-module");
		default:
			result.push("default");
	}
	for (const item of [1, 2]) {
		result.push(item);
		break;
		require("./non-existent-module");
	}
	expect(result).toEqual([1, 1]);
});

it("should keep statements after the switch", () => {
	const f = () => {
		switch ("a") {
			case "a":
				try {
					break;
				} finally {
				}
				require("./non-existent-module");
			case "b":
				require("./non-existent-module");
		}
		return "after";
	};
	expect(f()).toBe("after");
});

it("should eliminate statements after continue and stop switch fall-through", () => {
	let result = [];
	for (const item of [1, 2]) {
		switch (1) {
			case 1:
				result.push(item);
				continue;
				require("./non-existent-module");
			case 2:
				require("./non-existent-module");
		}
	}
	for (const item of [3, 4]) {
		result.push(item);
		continue;
		require("./non-existent-module");
	}
	expect(result).toEqual([1, 2, 3, 4]);
});

it("should keep do-while test reachable when body terminates after a conditional continue", () => {
	let steps = 0;
	do {
		if (steps === 0) {
			steps++;
			continue;
		}
		steps++;
		break;
	} while (require("./do-while-dep").ok);
	expect(steps).toBe(2);
});

it("should keep var declarations inside with in removed code", () => {
	expect(require("./with-dep")).toEqual(["undefined", undefined, undefined]);
});

it("should remove unreachable cases from the output", () => {
	const content = fs.readFileSync(__filename, "utf-8");
	expect(content).not.toMatch(/require\("\.\/non-existent-module"\)/);
});
