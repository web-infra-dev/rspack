import "./await-using";
import state from "./state";

state.order.push("index");

it("should treat a module with only top-level await using as an ES module", () => {
	expect(state.topThis).toBe(undefined);
	expect(state.order).toEqual(["body", "disposed", "index"]);
});
