var crypto = require("./crypto-like");
if (typeof crypto.privateEncrypt !== "function") {
	exports.privateEncrypt = require("./browser").privateEncrypt;
} else {
	exports.privateEncrypt = crypto.privateEncrypt;
}
