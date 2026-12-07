import { f } from "./barrel";

it("should keep the call wrapper in sync with the re-exported function", () => {
	expect(f()).toBe(WATCH_STEP === "0" ? "free" : "undefined");
});
