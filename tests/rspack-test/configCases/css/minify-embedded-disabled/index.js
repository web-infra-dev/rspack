import text from "./style.css";

it("should leave embedded CSS alone when no CSS minimizer taps the hook", () => {
	expect(text).toContain("color : #ff0000 ;");
	expect(text).toContain("margin : 10px 10px 10px 10px ;");
	expect(text).toContain(".empty {   }");
});
