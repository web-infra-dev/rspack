import { rs } from 'rstack/test';

// Source tests run in Node.js without the build-time defines.
rs.stubGlobal('IS_BROWSER', false);
