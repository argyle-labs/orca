import { argyleConfig } from './index.js';

export default argyleConfig({ tsconfigRootDir: new URL('.', import.meta.url).pathname });
