rs.mock('./src/lazy-barrel', { mock: true });

export const loadSetupComp = () => import('./src/scoped-mock/setupComp.js');
