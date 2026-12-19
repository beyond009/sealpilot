declare module "virtual:sealpilot/sandbox-assets" {
  const assets: { runtime: string; css: string };
  export default assets;
}

/** A plugin entry bundled for a sandbox frame (see bundlePlugin): the module's source text. */
declare module "*?sp-sandbox-bundle" {
  const source: string;
  export default source;
}
