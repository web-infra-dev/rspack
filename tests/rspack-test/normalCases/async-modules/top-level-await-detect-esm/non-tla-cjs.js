const topThisIsExports = this === exports;

function getThis() {
	return this;
}

async function asyncFn() {
	return await Promise.resolve(1);
}

const asyncArrow = async () => await Promise.resolve(2);

class Holder {
	async method() {
		return await Promise.resolve(3);
	}
	field = async () => await Promise.resolve(4);
	static {
		(async () => await Promise.resolve(5))();
	}
}

var await = x => x * 2;
const awaitCall = await(21);

module.exports = {
	topThisIsExports,
	sloppyThisDefined: getThis() !== undefined,
	awaitCall,
	asyncFn,
	asyncArrow,
	Holder
};
