import {
	chain,
	conditional,
	logical,
	nested,
	run,
	start,
	testOnly,
	typedCheck,
	work
} from "./removed";
import {
	exported,
	exportedOnlyInDeadCode,
	keep,
	shadow,
	viaDefine
} from "./kept";
import { withEval } from "./evaluated";

it("should drop local functions only reachable from dead define branches", () => {
	expect(run()).toBe("run");
	expect(work(1)).toBe(1);
	expect(logical()).toBe(false);
	expect(conditional()).toBe("prod");
	expect(start()).toBe("start");
	expect(typedCheck()).toBe("typed");
	expect(nested()).toBe("nested");
	expect(testOnly()).toBe("quiet");
	expect(chain()).toBe("chain");
});

it("should keep functions that stay reachable", () => {
	expect(keep()).toBe("shared");
	expect(exportedOnlyInDeadCode()).toBe("dead");
	expect(exported()).toBe("exported");
	expect(viaDefine()).toBe("helper");
	expect(shadow(true)).toBe("shadowed");
	expect(withEval()).toBe("evaluated");
});
