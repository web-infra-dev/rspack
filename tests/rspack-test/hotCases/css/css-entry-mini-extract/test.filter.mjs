export default (config) => {
	const [major] = process.versions.node.split(".").map(Number);
	return config.target === "web" && major >= 18;
};
