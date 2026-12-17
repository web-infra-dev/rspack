// Applied to the released bundler runtime so it behaves like a release from
// before shared identity support: it works, but advertises neither capability.
module.exports = (source) => `${source}
delete exports.bundlerRuntime.supportsSharedIdentity;
delete exports.bundlerRuntime.supportsDeclaredShareScopes;
`;
