it("should not create a new tiny CSS chunk when minRemainingSize rejects JS from a reused mixed chunk", async () => {
	const [mixed, consumer] = await Promise.all([
		import(/* webpackChunkName: "MixedReuse" */ "./mixed"),
		import(/* webpackChunkName: "MixedConsumer" */ "./mixed-consumer")
	]);
	expect(consumer.default).toBe("consumer:" + mixed.default);
});
