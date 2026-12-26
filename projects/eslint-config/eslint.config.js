import { argyleConfig } from './index.js';

export default argyleConfig({ tsconfigRootDir: import.meta.dirname, ignores: ['index.js', 'index.d.ts'] });
