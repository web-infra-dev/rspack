exports.load = () => import(/* webpackChunkName: "box", webpackFetchPriority: "low" */ "./heavy");
exports.probe = () => import(/* webpackMode: "weak" */ "./heavy");
