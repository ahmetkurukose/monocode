// Types of the JSX automatic runtime (`jsxImportSource: "@socode/plugin"`).

import type { SocodeElement } from "./index.js";

export { Fragment, JSX } from "./index.js";

export declare function jsx(type: unknown, props: Record<string, unknown> | null, key?: string | number): SocodeElement;
export declare function jsxs(type: unknown, props: Record<string, unknown> | null, key?: string | number): SocodeElement;
