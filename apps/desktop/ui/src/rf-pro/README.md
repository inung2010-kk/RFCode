# RF optional display boundary

This directory contains RF-authored contracts and public fallback components only.
The app imports `@rf/pro`; without private sources it resolves to `stub.tsx`.
The fallback preserves ordinary (`kind: text`) message text and the existing composer,
and hides optional displays. It renders neither `approval` nor `error` content.
The app's dedicated approval and error UI must present those signals independently;
integration must never rely on this optional display to surface them.
It does not attest that licensed components were tested.

The public Vite configuration resolves the alias name `@rf/pro` to the RF stub.
The Pro alias covers `@rf/pro` and its subpaths (`@rf/pro/…`), not `@rf/pro-x`.
There is no subpath implementation, so those imports fail closed. Other application
aliases are unaffected. Contracts are RF-authored and contain no
supplier types or comments. The default mode ignores private environment values.

The Vite owner calls `rfProBoundary({checkoutRoot, uiRoot, licensed})` from
`../../build/rf-pro-boundary.mjs`, uses `boundary.entry` for the alias, and installs
`rfProGuard(boundary, checkoutRoot)` after the other plugins. Licensed mode reads
only the environment variable `RF_PRIVATE_VENDOR_ROOT`. The existing private root
contains its own private manifest naming the local entry. This public helper has
no private source filename or local vendor location. Licensed mode rejects a
missing root, overlapping paths, or an entry/manifest escaping through symlinks.
No download, registry access, token or runtime environment exposure is supported.

Private sources, adapters, source manifests, patches, caches, intermediate assets,
and build output must stay outside the checkout, including ignored directories.
Source maps are disabled. A private build output directory must be separate from
both checkout and vendor root. Never publish that output as a JavaScript kit.

Licensed builds also require an explicit absolute `cacheDir` in Vite config, outside
both checkout and vendor root. For example, choose a build-cache sibling of the
checkout and set `cacheDir` to that resolved absolute path. Vite's default
`node_modules/.vite` is not allowed. There is no CLI `--cacheDir` replacement:
set it in Vite config before building. The helper reports this requirement before
Vite applies its default, and checks the final path again. Existing paths use native
realpath casing; new output/cache paths resolve their nearest existing ancestor.
Overlap checks also compare device and inode identities along existing ancestors,
so filesystem aliases such as macOS firmlinks cannot hide the same folder.

The build path check is a source/build aid, not the sole evidence of security
behavior or of Pro-public-zero. The independent trusted-corpus export gate,
positive Free provenance, review, CSP and runtime checks remain required.
No repository settings, public history, release authorization or launch gate is changed.
