/** The last segment of a path, whichever separator it uses. */
export function basename(path: string): string {
  return path.replace(/\\/g, "/").replace(/\/+$/, "").split("/").pop() || "/";
}
