# RF optional display boundary

This directory contains RF-authored contracts and public fallback components only.
The app imports `@rf/pro`; without private sources it resolves to `stub.tsx`.
The fallback preserves message text and the existing composer, and hides optional displays.
It does not attest that licensed components were tested.

The public Vite configuration resolves the alias name `@rf/pro` to the RF stub.
The type-only alias name `@rf/pro-contracts` names `contracts.ts`.
The licensed builder, private alias configuration and path checks live entirely
outside this checkout. It reads only `RF_PRIVATE_VENDOR_ROOT` to select existing
local private sources. No download, registry access, token, or runtime environment
exposure is supported. A licensed build must fail when its private root is absent.

Private sources, adapters, source manifests, patches, caches, intermediate assets,
and build output must stay outside the checkout, including ignored directories.
Source maps are disabled. A private build output directory must be separate from
both checkout and vendor root. Never publish that output as a JavaScript kit.

The build path check is a source/build aid, not the sole evidence of security
behavior or of Pro-public-zero. The independent trusted-corpus export gate,
positive Free provenance, review, CSP and runtime checks remain required.
No repository settings, public history, release authorization or launch gate is changed.
