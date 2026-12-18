// Keep the Windows package and update comparison versions numeric.
export function versionLabel(version: string) {
  return version === '2.0.0' ? 'v2-Rust' : 'v' + version;
}
