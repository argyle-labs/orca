# @argyle-labs/eslint-config

The strict ESLint flat config and tsconfig base for every argyle-labs TypeScript and Svelte UI: peacock and each plugin that ships a UI.

- ESLint: `@eslint/js` recommended, typescript-eslint `strictTypeChecked` and `stylisticTypeChecked` with type-aware linting, `eslint-plugin-svelte` recommended, and `eslint-comments` requiring a `-- reason` on every disable.
- tsconfig: `strict`, `noUncheckedIndexedAccess`, `exactOptionalPropertyTypes`, `noImplicitOverride`, `noPropertyAccessFromIndexSignature`, `noFallthroughCasesInSwitch`, `noImplicitReturns`.

Consumers define no rules of their own. They add only ignores for generated code, extra plugins, and a ratchet baseline for legacy code.

## Use

```js
import { defineConfig } from 'eslint/config';
import { argyleConfig } from '@argyle-labs/eslint-config';

export default defineConfig(argyleConfig({ tsconfigRootDir: import.meta.dirname, ignores: ['src/lib/client/**'] }));
```

```json
{ "extends": "@argyle-labs/eslint-config/tsconfig.json" }
```

Peer dependencies use caret ranges. `index.ts` is the source. `npm run build:committed` emits the committed `index.js` and `index.d.ts`, and `orca-lint` fails when they drift.

## Publishing

The `eslint-config` job in `.github/workflows/release.yml` publishes the package to the Gitea npm registry (`https://gitea.scottkey.me/api/packages/argyle-labs/npm/`) at the orca release version, on the `next` dist-tag for prereleases and `latest` for stable releases.
