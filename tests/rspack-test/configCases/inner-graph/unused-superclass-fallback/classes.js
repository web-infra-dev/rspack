const Object = 42;

class Base {}

export class WithConstructor extends Base {
	constructor() {
		super();
	}
}

export class WithoutConstructor extends Base {}

export function used() {
	return Object;
}
