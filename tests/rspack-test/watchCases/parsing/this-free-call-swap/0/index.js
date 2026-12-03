import a from "./a";
import b from "./b";

it("should regenerate the importer when this-free calls swap", () => {
	expect(a()).toBe(WATCH_STEP === "0" ? "free" : "undefined");
	expect(b()).toBe(WATCH_STEP === "0" ? "undefined" : "free");
});
