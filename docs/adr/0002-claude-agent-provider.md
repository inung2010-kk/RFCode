# ADR 0002: 선택형 공급자 "Claude Agent" (TypeScript 사이드카 + 공식 Agent SDK)

- 상태: 제안(ARCH, 2026-11-30). GUARD 검토 전. 작업지시서 RF-CODE-AGENT-SDK-WO(개정 1 포함)의 ARCH 항목.
- 기준: main 62520ba. ADR 0001(Rust 엔진)의 원칙(작은 런타임, wire 계약 불변, 프로세스 그룹, env 허용 목록, 오류 원문 비누출)을 그대로 따른다.
- 표기: [추정]은 실측 전 값, [확인 필요]는 공식 문서나 실측으로 닫아야 하는 항목이다. 확인 방법은 §11에 모았다.
- 출처(2026-11-30 열람): Agent SDK 개요 https://code.claude.com/docs/en/agent-sdk/overview , TypeScript 레퍼런스 https://code.claude.com/docs/en/agent-sdk/typescript , 권한 https://code.claude.com/docs/en/agent-sdk/permissions , 헤드리스 https://code.claude.com/docs/en/headless , CLI 레퍼런스 https://code.claude.com/docs/en/cli-reference

## 1. 결정

1. 공급자 "Claude Agent"(id `claude-agent`)를 선택형으로 추가한다. 기존 OpenAI 호환 공급자는 그대로이고 기본값도 그대로다.
2. 구조(WO 개정 1): `sidecar/claude-agent/`의 TypeScript 사이드카가 공식 `@anthropic-ai/claude-agent-sdk`를 쓴다. Rust 엔진은 코어(세션·ACP·shell-guard·승인·오류 정규화)를 그대로 갖고, 사이드카를 자식 프로세스로 띄워 내부 프로토콜(§3, stdio JSON lines)로 구동한다.
3. Claude Code 실행 파일은 동봉하지 않는다. 사용자가 설치한 `claude`를 엔진이 탐지(§5)해 SDK `pathToClaudeCodeExecutable`로 넘긴다. 동봉은 약관 검토(ATLAS)와 CEO 결정 전까지 보류한다.
4. 인증은 사용자 Anthropic API 키(키체인)만 쓴다. claude.ai 구독 로그인 경로는 코드·UI·안내 어디에도 두지 않고, 실행 중에도 차단을 확인한다(§6).
5. CLI 내장 도구는 끈다. 모델이 쓰는 도구는 RF Code 도구뿐이고, 실행은 Rust가 한다(shell-guard·승인 흐름 그대로). 사이드카는 혼자서 어떤 도구도 허용하지 않는다(§4).
6. 앱 wire 계약(ACP)은 바꾸지 않는다. 추가는 공급자 id 1개와 오류 코드 7개(§7)뿐이다.

### 1.1 버린 안

- 안 R(Rust가 CLI를 `--output-format stream-json`으로 직접 구동, Node 없음): 런타임은 가장 작지만, CEO 개정 1("코드 일부는 TypeScript로")이 공식 SDK 사용을 지시했다. SDK의 권한 콜백·init 검증을 그대로 쓰는 쪽이 비공식 stream-json 해석보다 변경에 강하다. 사이드카 런타임을 끝내 넣을 수 없게 되면(§8 CEO 결정) 이 안으로 돌아간다. 내부 프로토콜(§3)은 두 안에서 같게 두어 Rust 쪽 코드를 버리지 않는다.
- 사이드카가 CLI 내장 도구(Bash·Edit 등)를 쓰고 `canUseTool`로만 막는 안: 권한 평가 순서상 allow 규칙·권한 모드·관리 정책이 `canUseTool`보다 먼저라(권한 문서 "How permissions are evaluated"), 한 군데만 열려도 RF Code 승인·shell-guard를 우회한다. 그래서 구조로 막는다(§4).

## 2. 프로세스 모델

```
RF Code.app (Swift) ──ACP stdio──> rf-engine (Rust)
                                     └─ sidecar (TS, 프로세스 그룹 리더) ──SDK──> claude (사용자 설치 CLI)
```

- 세션당 사이드카 1개, 요청(턴) 중에만 산다. 턴이 끝나면 사이드카가 스스로 끝나고, 엔진은 종료 상태를 거둔다. 상주 프로세스는 두지 않는다(1차). 시작 비용 실측(T6) 후 세션 상주로 바꿀 수 있다.
- 엔진이 사이드카를 `process_group(0)`으로 띄운다. SDK가 띄우는 CLI와 그 자식은 같은 그룹에 남는다고 [확인 필요, T4] 보고, 종료는 그룹 단위(ADR 0001 §4.4: SIGTERM → 2초 → SIGKILL)로 한다.
- stdin은 내부 프로토콜, stdout은 내부 프로토콜, stderr는 엔진이 읽어 버린다(줄 수와 바이트 수만 센다). stderr 내용은 로그·오류·앱으로 보내지 않는다(§7).
- env는 허용 목록(ADR 0001 §4.4의 HOME, USER, LOGNAME, TMPDIR, LANG, LC_ALL, PATH, SHELL) + `ANTHROPIC_API_KEY` 하나다. 사이드카도 SDK `env` 옵션에 같은 목록을 명시해 넘긴다(이 옵션은 process.env를 합치지 않고 대체한다, TS 레퍼런스 Options `env`). `CLAUDE_CODE_OAUTH_TOKEN`, `ANTHROPIC_AUTH_TOKEN`, `ANTHROPIC_BASE_URL`, 프록시 변수는 넘기지 않는다.
- 작업 폴더는 세션의 신뢰된 폴더(설계 폴더 신뢰)만 SDK `cwd`로 준다.

## 3. 내부 프로토콜 (엔진 ↔ 사이드카)

- 한 줄 = JSON 객체 1개, UTF-8, `\n` 구분, 줄 상한 8 MiB(ADR 0001 jsonrpc와 같음). 상한 초과·파싱 실패·모르는 `t`는 프로토콜 오류로 보고 엔진이 그룹을 끝낸다.
- 버전: 첫 줄은 사이드카의 `hello`. `proto`가 엔진이 아는 값과 다르면 바로 끝낸다.

엔진 → 사이드카

| t | 필드 | 뜻 |
|---|---|---|
| `start` | `proto`, `cli` (탐지한 절대 경로), `cwd`, `model`, `messages` (대화), `tools` (RF 도구 스키마 목록), `max_turns` | 턴 시작. 키는 이 줄에 넣지 않는다(env로만) |
| `tool_result` | `call`, `ok`, `content` | RF 도구 실행 결과(Rust가 승인·실행한 뒤) |
| `perm_result` | `req`, `allow` | `canUseTool` 왕복의 답 |
| `cancel` | — | 턴 취소 |

사이드카 → 엔진

| t | 필드 | 뜻 |
|---|---|---|
| `hello` | `proto`, `sdk` (SDK 버전) | 시작 확인 |
| `init` | `cli_version`, `tools`, `key_source` | SDK init 메시지에서 뽑은 값. 엔진이 §6 검사 |
| `text` | `s` | 모델 텍스트 조각 |
| `tool_call` | `call`, `name`, `args` | RF 도구 호출 요청(SDK MCP 처리기가 보냄). 엔진이 실행하고 `tool_result`로 답할 때까지 SDK 쪽은 기다린다 |
| `perm_request` | `req`, `tool` | SDK `canUseTool` 호출. 입력값은 보내지 않는다(판단은 이름으로만, 실제 판정은 `tool_call` 실행 단계) |
| `usage` | `input`, `output` | 토큰 수 |
| `finish` | `reason` | 아래 §3.1 값만 |
| `error` | `code` | §7 코드 목록 값만. 문장 없음 |
| `done` | — | 마지막 줄. 그 뒤 사이드카는 exit 0 |

### 3.1 SDK 메시지 → 내부 프로토콜 → 엔진 `Delta`

사이드카는 SDK 메시지 중 아래만 읽고 나머지 종류(훅·작업·플러그인·상태 등 30여 종, TS 레퍼런스 `SDKMessage`)는 버린다. 허용 목록 방식이라 SDK에 새 종류가 생겨도 새어 나가지 않는다.

| SDK 메시지 | 사이드카 출력 | 엔진 `Delta`(provider.rs) |
|---|---|---|
| `system`/`init` | `init` | (없음, §6 검사) |
| `stream_event` 중 `content_block_delta`·`text_delta` (`includePartialMessages: true`) | `text` | `Text` |
| `stream_event`의 thinking 조각 | 버림(1차) | — |
| `assistant` 완성 메시지 | 버림(조각으로 이미 보냄). 조각이 하나도 없던 턴이면 text 블록만 `text` 1회 | `Text` |
| SDK MCP 처리기 호출(`mcp__rf__*`) | `tool_call` | ACP `tool_call` 알림 → Rust 도구 실행 경로 |
| `result` `success`, `stop_reason` = `end_turn`/`stop_sequence` | `usage`, `finish: stop`, `done` | `Usage`, `Finish("stop")`, `Done` |
| `result` `success`, `stop_reason` = `max_tokens` | `finish: length` | `Finish("length")` |
| `result` `error_max_turns` | `finish: length` | `Finish("length")` |
| `result` `error_during_execution`, 그 밖의 `error_*`, `is_error: true` | `error: agent_failed`, `done` | `Error{code:"agent_failed"}`, `Done` |
| 모르는 `stop_reason` | `finish: unknown` | `Finish(UNKNOWN)` |

- `usage`는 `result.usage`의 input·output 토큰 수만 쓴다. 비용(`total_cost_usd`)은 1차에서 버린다.
- 도구 호출은 `Delta::ToolCall`(OpenAI 스트림의 조각 조립용)로 흉내 내지 않는다. 이 공급자에서는 SDK가 도구 루프를 돌리므로, 엔진은 `tool_call` 줄을 받으면 바로 기존 도구 실행 함수(승인 → shell-guard → 실행)를 부르고 ACP `tool_call`·`tool_call_update` 알림을 보낸다. 엔진의 세션 루프(설계 §3)는 이 공급자에 한해 "공급자가 도구 루프를 소유"하는 분기를 가진다. 분기 위치와 이름은 FORGE가 정한다.

## 4. 권한: 사이드카는 아무것도 허용하지 않는다

세 겹으로 막는다. 한 겹이 SDK 버전 차이로 뚫려도 나머지가 막는다.

1. 구조: CLI 내장 도구를 끈다. SDK `tools: []`(내장 도구 없음) + `disallowedTools`에 내장 도구 이름 전부(Bash, Read, Edit, Write, Glob, Grep, WebFetch, WebSearch, Task, NotebookEdit 등) + `extraArgs: { bare: null }`(훅·CLAUDE.md·`.mcp.json`·플러그인 자동 로드 없음, 헤드리스 문서 `--bare`) + `settingSources: []`(사용자·프로젝트·로컬 설정의 allow 규칙 미로드) + `strictMcpConfig: true` + `persistSession: false`. 모델이 보는 도구는 SDK 프로세스 내 MCP 서버 `rf`(`createSdkMcpServer`)의 `mcp__rf__*`뿐이고, 그 처리기는 실행하지 않고 `tool_call`을 엔진으로 보낸 뒤 `tool_result`를 기다린다. 실제 실행은 Rust의 기존 경로(승인 UI·shell-guard·폴더 신뢰)다.
2. 콜백: `permissionMode: "default"`, `allowedTools` 없음. `canUseTool`은 매번 `perm_request`로 엔진에 묻는다. 엔진은 `mcp__rf__` 접두사이고 등록된 RF 도구 이름이면 allow, 그 밖은 deny(`interrupt: true`). 응답이 없으면(취소·타임아웃) deny. 사이드카에 기본 allow 경로를 두지 않는다. 승인 UI는 `tool_call` 실행 단계에서 한 번만 띄운다(같은 호출에 두 번 묻지 않음).
3. 실행 중 검사: `init`의 `tools` 목록이 `mcp__rf__*`만이 아니면(관리 정책·버전 차이로 내장 도구가 살아난 경우) 엔진이 즉시 그룹을 끝내고 `error: tools_not_isolated`. 

- 남는 위험: 엔드포인트 관리 정책(managed settings)은 `settingSources: []`로도 막히지 않는다(TS 레퍼런스 `settingSources`). 3번 검사가 도구 쪽은 막지만, 관리 정책의 훅이 bare 모드에서 도는지는 [확인 필요, T7].
- GUARD 판정 기준(WO): 1~3 중 하나라도 빠지면 권한 우회 HIGH.

## 5. 탐지와 버전

- 후보 경로(순서대로, 셸 PATH나 로그인 셸은 쓰지 않음): 사용자가 설정에서 고른 경로 → `~/.local/bin/claude` → `/opt/homebrew/bin/claude` → `/usr/local/bin/claude`. 심볼릭 링크는 실제 경로로 푼다.
- 받아들이는 조건: 일반 파일, 실행 가능, 소유자가 현재 사용자 또는 root, 그룹·기타 쓰기 권한 없음. 아니면 `error: cli_unsafe`(앱은 "설치 상태 확인" 안내).
- 버전: `claude --version`을 env 허용 목록(키 없음)으로 3초 [추정, T8] 안에 실행해 `^(\d+)\.(\d+)\.(\d+) \(Claude Code\)$`만 받는다. 형식이 다르면 `cli_not_found`.
- 버전 기준: SDK는 `package-lock`에서 정확한 버전으로 고정한다. 문서상 SDK 버전은 동봉 CLI 버전을 따라간다(예: SDK 0.3.191 ↔ CLI 2.1.191). 최소 CLI 버전은 고정한 SDK의 짝 버전으로 두고, 낮으면 `cli_version_unsupported`. 더 낮은 CLI와의 호환 범위는 [확인 필요, T9]. 탐지 결과는 엔진이 세션 시작 때 한 번 캐시하고, 사용자가 설정에서 "다시 찾기"를 누를 때만 갱신한다.
- 미설치·버전 낮음 안내 문구는 PIXEL·SWIFT가 정한다. 설치 명령이나 링크를 넣을 때는 공식 설치 문서만 가리키고, 구독·로그인 언급은 넣지 않는다.

## 6. 키와 구독 로그인 차단

- 키: 키체인(ADR 0001 §5) → 엔진 메모리 → 사이드카 env `ANTHROPIC_API_KEY`. 내부 프로토콜·인자·파일·로그에는 넣지 않는다. 사이드카 시작 뒤 엔진 쪽 사본은 지운다(zeroize).
- 구독 경로 차단 3가지:
  1. `--bare`: bare 모드는 OAuth 자격증명과 시스템 키체인을 읽지 않는다(헤드리스 문서). 사용자가 터미널에서 claude.ai로 로그인해 둔 상태여도 그 자격이 쓰이지 않는다.
  2. env: OAuth 토큰 변수를 넘기지 않는다(§2).
  3. 실행 중 검사: `init.key_source`(SDK `apiKeySource`)가 `"ANTHROPIC_API_KEY"`가 아니면 첫 API 요청 전에 그룹을 끝내고 `error: auth_mode`. `"none"`은 claude.ai 로그인 등 다른 인증이라는 뜻이다(TS 레퍼런스 `ApiKeySource`). init이 첫 요청보다 먼저 오는지는 [확인 필요, T10].
- UI: 공급자 설정에는 "Anthropic API 키" 입력만 둔다. "로그인", "구독", "Pro/Max" 같은 문구·버튼·링크는 두지 않는다(WO 결정 3, Agent SDK 개요의 "Unless previously approved, Anthropic does not allow third party developers to offer claude.ai login or rate limits…").

## 7. 오류: 원문 비누출

- 사이드카는 SDK·CLI의 오류 문장, 스택, stderr, API 응답 본문을 내보내지 않는다. 내부 프로토콜의 `error`는 코드만 가진다.
- 엔진은 코드를 허용 목록으로 거른다. 목록 밖이면 `unknown`.
- 앱으로 가는 추가 코드(계약 추가, SWIFT 영향): `cli_not_found`, `cli_version_unsupported`, `cli_unsafe`, `sidecar_unavailable`(런타임·사이드카 없음, §8), `auth_mode`, `tools_not_isolated`, `agent_failed`. 키가 틀린 경우 등 API 오류는 SDK가 구분해 주는 범위에서 기존 `ERROR_CODES`(`rate_limit_exceeded` 등)로 바꾸고, 구분할 수 없으면 `agent_failed`. 구분 방법(`SDKAssistantMessage.error` 같은 구조화 필드만 사용, 문장 매칭 금지)은 [확인 필요, T11].
- 시험: 가짜 SDK가 키 모양 문자열·경로·스택을 담은 오류를 내도 엔진 stdout·로그에 그 문자열이 0건.

## 8. 사이드카 런타임 (CEO 결정)

실측(ARCH, 2026-11-30, 이 Mac, 저장소 밖 scratch):

| 항목 | 값 | 방법 |
|---|---|---|
| `bun build --compile` 최소 실행 파일(Bun 1.4.2, arm64) | 62,226,930 바이트, ad-hoc·linker 서명 | stdin→stdout 에코 한 줄짜리 |
| SDK 0.3.332를 Node용 단일 JS로 묶은 크기 | 1,102,846 바이트(minify) | `bun build --target=node`; Node 24에서 `import` 성공(`typeof query` = function), API 호출 없음 |
| SDK npm 설치(optional 제외) | node_modules 63 MB, 104 패키지 | `npm install --omit=optional --ignore-scripts` |
| SDK의 플랫폼 CLI 패키지(darwin-arm64) | 압축 해제 383,795,864 바이트 | `npm view … dist.unpackedSize` |
| 이 Mac에 설치된 `claude` 실행 파일 | 363,855,808 바이트, `2.1.330 (Claude Code)` | `stat`, `claude --version`(아래 주의) |
| SDK를 넣은 `bun --compile` 사이드카 | 63,597,426 바이트(gzip -9 26,062,389). JS 묶음 gzip -9는 337,247 | `import {query}` 후 stdin 1줄 에코, API 호출 없음 |
| B를 hardened runtime + 권한 없음으로 ad-hoc 서명 | 실행 실패(exit 1, `ReferenceError: SharedArrayBuffer is not defined`) | `codesign -f -o runtime -s -` |
| B를 hardened runtime + `allow-jit`으로 ad-hoc 서명 | 실행 성공 | 같은 방법 + entitlements |
| 위 파일에 quarantine 속성을 붙인 뒤 Gatekeeper 평가 | `rejected`(붙이기 전에도 `rejected`) | `spctl --assess --type execute -v` |
| SDK 라이선스 | "SEE LICENSE IN README.md"(README는 Anthropic Commercial Terms를 가리킴), 플랫폼 패키지는 "SEE LICENSE IN LICENSE.md" | `npm view` |

- 결론: SDK는 JS만으로 동작하지 않고 Claude Code 실행 파일(약 360 MB)을 띄운다. 그래서 어떤 안이든 CLI는 사용자 설치본을 쓴다(§1 결정 3). 남는 선택은 JS를 돌릴 런타임이다.

| 안 | 앱에 더해지는 크기 | 서명·공증 | 사용자 조건 |
|---|---|---|---|
| A. 사용자 Node(≥18.14, SDK `engines`) + 앱 Resources의 JS 묶음 | 약 1.1 MB | JS는 앱 서명의 리소스 봉인에 포함. 실행하는 node는 사용자 것 | Node 설치 필요. 없으면 `sidecar_unavailable` |
| B. `bun --compile` 사이드카를 앱에 동봉 | 약 63 MB 이상(SDK 포함 시 더 큼, T6) | 회사 인증서로 서명·공증 필요(현재 없음) | 없음 |
| C. 최초 사용 시 B를 내려받기 | 0(내려받기 약 63 MB+) | 내려받은 실행 파일도 서명·공증 필요. 자체 서명으로는 Gatekeeper 통과 불가 | 네트워크 |

- 서명 영향(실측): Bun 실행 파일은 hardened runtime에서 `allow-jit` 없이는 시작하지 못한다. 그래서 B·C는 ADR 0001 §6이 엔진에서 없앤 JIT 권한을 사이드카에 다시 들인다. 자체(ad-hoc) 서명 파일은 Gatekeeper가 거절하므로 C의 내려받은 파일(quarantine 붙음)은 회사 Developer ID 서명·공증 없이는 사용자 Mac에서 열리지 않는다. A는 우리 쪽 실행 파일이 없어 이 문제가 없다.
- ARCH 권고: 1차 A. 앱 기본 크기 기본안(미포함)에 맞추려면 JS 묶음(1.1 MB, 압축 0.34 MB)도 사용자가 공급자를 켤 때 내려받고, 엔진이 앱에 고정된 SHA-256으로 검증한 뒤에만 실행한다(JS는 Gatekeeper 대상이 아니므로 해시가 유일한 무결성 장치). 앱에 넣는 쪽을 택해도 크기 영향은 0.34 MB다(CEO 결정). Node가 없는 사용자가 많다는 근거가 생기면 B를 선택형 내려받기 구성요소로 재검토하되, 회사 인증서·공증과 `allow-jit` 위험 수용이 전제다.
- A의 위험: 사용자 node 버전 차이. 최소 버전 미만이면 `sidecar_unavailable`. JS 묶음 변조는 앱 서명 검증 범위(설치 후 실행 시점 검증은 [확인 필요, T12]).

## 9. Windows 차이 (1차는 빌드만)

| 항목 | macOS | Windows |
|---|---|---|
| 종료 | 프로세스 그룹 + killpg | Job Object(`KILL_ON_JOB_CLOSE`)에 사이드카를 넣음 |
| CLI 후보 | §5 | `%USERPROFILE%\.local\bin\claude.exe` 등 [확인 필요, T13] |
| 런타임 | node | `node.exe`(안 A), bun `--target=bun-windows-x64`(안 B) |
| 키 | 키체인 | Windows 자격 증명 관리자(ADR 0001 §7) |
| 권한 검사 | 소유자·쓰기 비트 | ACL(1차는 경로가 사용자 프로필 아래인지만) |

## 10. 작업 분담과 PR 순서 (각 400줄 이하)

1. ARCH: 이 ADR.
2. FORGE2: `sidecar/claude-agent/` — TS strict, SDK 정확 버전 고정, lock·라이선스 목록. `query()`를 §4 옵션으로 감싸고 §3 프로토콜을 말함. 가짜 SDK(`query`를 대체하는 모의 모듈)로 시험: 스트리밍·권한 왕복·취소·init 검사.
3. FORGE: `engine-rust/src/provider/claude_agent/` — 탐지(§5), spawn·env·그룹 종료(§2), 프로토콜 해석(§3), §4·§6 검사, 오류 정규화(§7). 가상 사이드카 픽스처(스크립트)로 시험: 스트리밍, 취소, kill, 비정상 종료, 줄 상한, 모르는 `t`, init 검사 실패. 실제 CLI·API 호출 없음. R3c(#27) 흐름 위에 쌓는다.
4. SWIFT: 공급자 선택, API 키 입력, §7 추가 코드 안내(PIXEL 스펙). #30 이후.
5. PIXEL: 설정 화면 목업. 구독·로그인 문구 없음.
6. GUARD: 구독 로그인 경로, 키 노출, 원문 누출, 권한 우회 = HIGH.

## 11. 확인 방법

| # | 항목 | 확인 방법(통과 기준) | 담당 |
|---|---|---|---|
| T1 | `tools: []`가 내장 도구를 모두 끈다 | 모의 시험으로는 확인 불가. 실계정 시험(CEO 승인 후)에서 `init.tools`가 `mcp__rf__*`뿐인지. 그 전까지 §4의 3번 검사가 안전장치 | FORGE2, CEO 승인 후 |
| T2 | `extraArgs: { bare: null }`가 `--bare`로 전달됨 | SDK가 CLI를 띄우는 인자를 `pathToClaudeCodeExecutable`에 둔 가짜 실행 파일로 기록해 `--bare` 포함 확인(API 호출 없음) | FORGE2 |
| T3 | `env` 옵션이 대체 동작 | 같은 가짜 실행 파일로 받은 env가 허용 목록 + 키뿐인지 | FORGE2 |
| T4 | CLI가 사이드카와 같은 프로세스 그룹 | 같은 가짜 실행 파일이 손자를 띄우고, 엔진 그룹 종료 뒤 `ps -g <pgid>` 0줄 | FORGE |
| T5 | 내부 프로토콜 왕복 | 가상 사이드카 픽스처로 §3 표의 모든 `t` 1회 이상, 상한 초과·모르는 `t`는 종료 | FORGE |
| T6 | 사이드카 시작 시간·크기(안 A/B) | `start`→`hello` 왕복 중앙값 30회, 묶음 크기 | BUILD |
| T7 | 관리 정책 훅이 bare에서 도는지 | 공식 문서 확인, 문서에 없으면 미확인으로 남김 | ARCH |
| T8 | `--version` 3초 | 가짜 실행 파일이 5초 잠들 때 3초 ±0.2초에 `cli_not_found` | FORGE |
| T9 | CLI 최소 버전 정책 | SDK 변경 기록·문서에서 하위 호환 언급 확인. 없으면 짝 버전 이상만 허용 유지 | ARCH·FORGE2 |
| T10 | init이 첫 API 요청보다 먼저 | 실계정 시험(CEO 승인 후). 그 전까지는 `auth_mode` 검사를 첫 `text` 전 필수 조건으로 둠 | FORGE2 |
| T11 | API 오류 구분 필드 | TS 레퍼런스의 구조화 오류 필드 확인, 문장 매칭 없음 | FORGE2 |
| T12 | Resources JS 변조 감지 | ad-hoc 서명 앱에서 JS 1바이트 변조 뒤 `codesign --verify --deep --strict` 실패 | BUILD |
| T13 | Windows CLI 설치 경로 | 공식 설치 문서 | ARCH |

## 12. 남은 위험

- SDK·CLI는 Anthropic이 자주 바꾼다. SDK 정확 버전 고정, §3.1 허용 목록, §4 3번 검사로 변화를 "실패로 멈춤"으로 바꾼다(조용히 열리지 않게).
- 약관: SDK는 Commercial Terms 적용. 재배포(안 B의 SDK 동봉, CLI 동봉)와 "Claude Agent" 명칭 사용은 ATLAS 약관 검토 후 CEO 결정. 변호사 확인 권고.
- 실계정 시험이 없으면 T1·T10은 닫히지 않는다.

## 13. CEO 결정 필요

1. 사이드카 런타임: 안 A(권고) / B / C(§8).
2. 실계정 시험(T1·T10) 승인 시점.
3. 표시 이름 "Claude Agent" 사용 여부(약관 검토와 함께).
