import content from "temporary-asset";

it("reads the current contents when a file shrinks after resolution", () => {
	expect(content).toBe("small");
});
