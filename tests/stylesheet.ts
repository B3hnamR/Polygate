import { readFileSync } from 'node:fs';

// Follow the same cascade order as Vite without including third-party fonts.
export function stylesheet() {
  const root = new URL('../src/styles.css', import.meta.url);
  return readFileSync(root, 'utf8').replace(/@import '(\.\/styles\/[^']+\.css)';/g,
    (_, file) => readFileSync(new URL(file, root), 'utf8'));
}
