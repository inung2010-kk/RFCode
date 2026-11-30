# Third-party notices: Claude Agent sidecar

RF Code is MIT-licensed. The MIT license does NOT apply to the components below. They are not in this
repository; the build installs them at the exact versions in `bun.lock` and puts them in the app bundle.

## Anthropic proprietary, not MIT

| component | version | where in the app |
|---|---|---|
| `@anthropic-ai/claude-agent-sdk` | 0.3.332 | compiled into `Contents/Helpers/rf-agent-sidecar` |
| `@anthropic-ai/claude-agent-sdk-darwin-arm64` / `-darwin-x64` (Claude Code 2.1.332, file `claude`) | 0.3.332 | `Contents/Helpers/claude`, unmodified, Anthropic's signature kept |

License text (LICENSE.md in both packages):
"© Anthropic PBC. All rights reserved. Use is subject to the Legal Agreements outlined here:
https://code.claude.com/docs/en/legal-and-compliance."

Whether these may be redistributed inside RF Code is not yet confirmed. Checking the terms is a release gate
(RF-CODE-AGENT-SDK-WO revision 2).

## Open-source packages

Everything else the sidecar bundles is open source (MIT, ISC, BSD-2/3-Clause, Apache-2.0). The full list with
versions is `THIRD_PARTY_LICENSES.md`, generated from `bun.lock`.
