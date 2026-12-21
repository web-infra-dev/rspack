switch (1) {
	case 0:
		with ({}) {
			var x = 1;
		}
		break;
	case 1:
		module.exports = [typeof x, x];
}

if (false) {
	with ({}) {
		var y = 1;
	}
}

module.exports.push(y);
