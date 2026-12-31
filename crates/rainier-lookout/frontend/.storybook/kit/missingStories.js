import { existsSync, globSync } from 'node:fs';
import path from 'node:path';

/** Components without a stories file beside them, for a unit test to keep at none. */
export function missingStories(root, globs = ['src/**/*.vue']) {
  return globSync(globs, { cwd: root, exclude: ['**/node_modules/**', '**/vendor/**'] })
    .filter((file) => !['js', 'ts'].some((type) => existsSync(path.join(root, file.replace(/\.vue$/, `.stories.${type}`)))))
    .sort();
}
