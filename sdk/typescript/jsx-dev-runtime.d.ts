// Types of the development JSX runtime.

import type { SocodeElement } from "./index.js";

export { Fragment, JSX } from "./index.js";

export declare function jsxDEV(
  type: unknown,
  props: Record<string, unknown> | null,
  key?: string | number,
  isStatic?: boolean,
  source?: unknown,
  self?: unknown,
): SocodeElement;
