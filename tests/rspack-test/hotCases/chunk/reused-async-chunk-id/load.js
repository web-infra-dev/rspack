module.exports = () => import(/* webpackChunkName: 'page' */ './a');
module.hot.accept();
---
module.exports = () => import(/* webpackChunkName: 'page' */ './b');
module.hot.accept();
