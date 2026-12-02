# ADR 0002: 선택형 공급자 "Claude Code" — 사용자 설치본을 엔진이 직접 구동 (stream-json)

- 상태: 제안(ARCH, 2026-11-30). GUARD 검토 전. 작업지시서 RF-CODE-AGENT-SDK-WO 개정 3·4의 ARCH 항목(개정 4: TS 코드 전부 범위 제외). 개정 1·2(TS 사이드카, SDK·`claude` 동봉)는 CEO 결정으로 폐기했고 이 문서가 이전 초안 전체를 대체한다.
- 기준: main `e000db7`. ADR 0001(Rust 엔진: 프로세스 그룹, env 허용 목록, 오류 원문 비누출)을 따른다. ADR 0003(ChatGPT 요금제)과 도구·승인 원칙을 공유한다.
- 표기: [추정]은 근거 부족, [확인 필요]는 공식 문서·픽스처로 닫을 항목(§11).
- 출처(2026-11-30 열람): https://code.claude.com/docs/en/cli-reference , …/headless , …/hooks , …/permissions , …/settings , …/setup
- 시험 원칙: 실제 Claude Code·실계정으로 시험하지 않는다. 가짜 `claude` 실행 파일(픽스처)만 쓴다.
- 개정 B(ARCH, 2026-12-02, GUARD3 #52 L1·L2·L3, #53 L1·L2 반영): §4.2 파일 쓰기 경로 검사, §4.5 브리지 결속(결속 값은 비밀이 아니라고 보고 호출 단위로 묶음), §4.3 `mcp__rfcode__*` 직접 호출 거절, §4.4 장부 소비, §3.1 `--setting-sources` 불사용 근거, §15 FORGE 작업 지시.

## 1. 결정

1. RF Code는 사용자 Mac에 이미 설치된 Claude Code(`claude`)를 찾아 Rust 엔진이 자식 프로세스로 구동하고, 그 위에 RF Code 화면을 씌운다.
2. 동봉하지 않는다: Agent SDK, `claude`, TS 사이드카, Bun 런타임. 앱 번들·저장소·THIRD_PARTY_NOTICES에 Anthropic 구성요소가 없다.
3. 연결 방식은 **stream-json**으로 확정한다: `claude -p --input-format stream-json --output-format stream-json`(§3).
4. 인증은 사용자 Claude Code가 이미 가진 방식을 따른다. RF Code는 Claude 로그인 화면·키 입력을 두지 않고, 사용자 Claude 설정·자격 증명 파일을 읽거나 복사하지 않는다(§6).
5. 권한은 완화하지 않는다. 모든 도구 호출을 shell-guard가 먼저 보고(PreToolUse 훅), 승인이 필요한 호출은 RF Code 승인 UI가 답한다(permission prompt tool). 둘 다 엔진으로 왕복한다(§4).

### 1.1 버린 안

- ACP: Claude Code 공식 CLI·헤드리스 문서에 ACP 모드가 없다(검색 0건). 외부 ACP 어댑터는 Agent SDK(TS) 위에서 돌아 개정 3(SDK·TS 미동봉)과 맞지 않는다.
- Agent SDK의 `canUseTool` 제어 프로토콜(stdin `control_request`)을 Rust로 직접 말하기: SDK 내부 규약이고 CLI 문서의 공개 계약이 아니다. 버전마다 깨질 위험. 공개 플래그(`--permission-prompt-tool`, 훅)를 쓴다.
- 대화형 TTY(PTY) 화면 긁기: 해석이 불안정하고 승인 왕복을 구조적으로 받을 수 없다.

## 2. 프로세스 모델

```
SwiftUI 앱 ──ACP(stdio)── rf-engine ──stdin/stdout stream-json── claude (사용자 설치본)
                              ▲                                    ├─ PreToolUse 훅 → rf-engine bridge-hook ─┐
                              └──────── 세션 소켓(0600) ───────────└─ MCP stdio  → rf-engine bridge-mcp  ──┘
```

- RF Code 세션 1개 = `claude` 프로세스 1개(턴 사이 유지). 첫 실행은 `--session-id <우리가 만든 UUID>`, 프로세스가 끝난 뒤에는 `--resume <같은 UUID>`로 다시 띄운다.
- 브리지: 엔진 실행 파일의 하위 명령 `bridge-hook`·`bridge-mcp`(새 바이너리 없음). `claude`가 이 둘을 띄우고, 둘은 세션 소켓으로 엔진에 묻는다. 소켓은 세션마다 엔진 임시 폴더(0700) 안 `b.sock`(0600). 첫 메시지로 세션 결속 값(32바이트 난수, env로 전달)을 확인한다.
- spawn: 프로세스 그룹, `env_clear()` 후 ADR 0001 허용 목록 + 브리지 소켓 경로·결속 값. RF Code의 BYOK 키(`ANTHROPIC_API_KEY` 등)·프록시 변수는 넣지 않는다(사용자 Claude Code의 인증 방식을 바꾸지 않음). `cwd`는 세션의 신뢰된 작업 폴더.
- stdout 줄 상한 8 MiB(넘으면 세션 종료 `claude_code_failed`). stderr는 읽어서 버린다(길이만 진단).

## 3. 연결: argv와 스트림

### 3.1 argv (고정 허용 목록)

```
claude -p --input-format stream-json --output-format stream-json --verbose
  --include-partial-messages
  --permission-mode default
  --permission-prompt-tool mcp__rfcode__approve
  --mcp-config '<inline: {"mcpServers":{"rfcode":{"type":"stdio","command":"<엔진 절대경로>","args":["bridge-mcp"]}}}>'
  --settings  '<inline: §4.2 훅 하나>'
  (--session-id <uuid> | --resume <uuid>)
```

- `--permission-mode default`: 사용자가 `defaultMode`를 `acceptEdits`·`bypassPermissions` 등으로 둬도 이 세션은 사람 확인 모드에서 시작한다(플래그가 설정을 덮음). 조이는 방향만 있다. v2.1.302부터는 플래그 없이도 `default`로 시작하지만 사용자 `permissions.defaultMode`가 덮을 수 있으므로 명시한다. `default`에서도 읽기 전용 Bash 등 승인 불필요 호출은 묻지 않고 실행되므로(권한 문서) shell-guard는 훅(§4.2)에 둔다.
- `--model`·`--setting-sources`·`--strict-mcp-config`는 넘기지 않는다(사용자 설정을 바꾸지 않음).
- `--setting-sources`를 고정하지 않는 이유(개정 B, GUARD3 #52 L2): (1) `user`를 빼면 사용자 훅·env·모델·인증 보조 설정(`apiKeyHelper` 등 [확인 필요, T13])까지 꺼져 사용자 Claude Code 동작을 바꾼다(§6·개정 3 원칙과 충돌). (2) `project`·`local`의 allow 규칙과 관리형 설정은 남으므로 작업 폴더 밖 쓰기를 막는 근거가 되지 못한다. 쓰기 범위는 §4.2 경로 검사로 우리가 직접 막는다.
- 금지(코드에 없어야 하고, 시험이 argv 전체를 허용 목록과 **정확히** 비교한다. GUARD HIGH): `--dangerously-skip-permissions`, `--allow-dangerously-skip-permissions`, `default` 외 `--permission-mode` 값, `--allowedTools`/`--allowed-tools`, `--add-dir`, `--settings` 안의 `permissions`·`defaultMode`·`allow` 키, 브리지 응답의 `updatedPermissions`, 훅 출력의 `allow`.

### 3.2 입력

- 턴마다 stdin에 user 메시지 한 줄(JSON). 스키마는 SDK `SDKUserMessage`와 같다고 본다 [확인 필요, T2]. 첨부·이미지는 1차 제외.

### 3.3 출력 → 엔진 `Delta` (허용 목록)

| stream-json | 처리 |
|---|---|
| `system`/`init` | §3.4 검사. `session_id`·`model` 기록 |
| `stream_event`(partial) | 텍스트 델타 → `Delta::Text`. thinking은 버림(1차) |
| `assistant`의 `tool_use` 블록 | 도구 카드(이름·입력 요약). §4.4 대조 장부에 기록 |
| `user`의 `tool_result` 블록 | 도구 카드 결과(길이 상한) |
| `system`/`api_retry` | 재시도 표시(`attempt`), `error` 범주로 §7 매핑 |
| `system`/`permission_denied` | 거절 표시 |
| `result` | 턴 종료. `is_error`면 §7. usage는 input·output 토큰만 |
| 그 밖 | 버림(모르는 type은 오류 아님. 새 type이 새어 나가지 않음) |

- 도구 루프는 Claude Code가 소유한다. 엔진은 표시와 승인 왕복만 한다. 세션 루프의 "공급자가 도구 루프를 소유" 분기는 FORGE가 정한다.

### 3.4 시작 검사 (실패하면 프로세스 종료, 첫 응답 표시 안 함)

- `init.permissionMode`가 `default`. 아니면 `claude_code_unsafe_mode`.
- `init.mcp_servers`에 `rfcode`가 연결됨. 아니면 `claude_code_bridge_unavailable`(승인 도구가 없으면 Manual `-p`는 승인 필요 호출을 거절해 위험은 없지만 기능이 안 된다).
- `init.capabilities`는 기능 탐지에만 쓴다(공식 권고: 버전 비교 대신).

## 4. 권한: 완화하지 않고 RF Code로 넘긴다

### 4.1 공식 평가 순서와 우리 자리

공식 순서(permissions 문서): 훅 → deny 규칙 → ask 규칙 → 권한 모드 → allow 규칙 → 승인 호스트. 그래서 두 자리에 들어간다.

1. PreToolUse 훅(모든 도구 호출, 사용자 allow 규칙보다 먼저): shell-guard.
2. permission prompt tool(Claude Code가 사람에게 물을 때만): RF Code 승인 UI.

### 4.2 훅 (shell-guard)

- `--settings` inline: `{"hooks":{"PreToolUse":[{"matcher":"*","hooks":[{"type":"command","command":"<엔진 절대경로>","args":["bridge-hook"],"onFailure":"block","timeout":30}]}]}}`.
- exec 형식(`command`+`args`, 셸 없음)과 `onFailure:"block"`(v2.1.295+): 브리지가 없거나 죽거나 시간이 넘으면 도구 호출이 막힌다. 공식: onFailure가 없으면 실패·시간 초과 시 그대로 실행된다.
- 브리지는 엔진에 `{tool_name, tool_input, tool_use_id}`를 보내고, 엔진이 아래 표로 판정한다. 출력은 **`deny` 또는 결정 없음(빈 출력, exit 0)** 둘뿐이다. `allow`(사람 확인을 건너뜀)·`ask`·`updatedInput`은 내지 않는다.

| 도구 | 판정 |
|---|---|
| `Bash` | shell-guard(`shell_refusal`). `command` 없음 → deny. 결속 보조 규칙(§4.5) 포함 |
| `PowerShell` | 항상 deny |
| `Write`·`Edit`·`MultiEdit`·`NotebookEdit` | 쓰기 경로 검사(아래). 통과하면 결정 없음 |
| `mcp__rfcode__` 로 시작하는 모든 이름 | 항상 deny(모델의 승인 도구 직접 호출, §4.3) |
| 그 밖 | 결정 없음(Claude Code 권한 흐름: 사람 확인 또는 사용자 규칙) |

- 쓰기 경로 검사(개정 B, GUARD3 #52 L2. 사용자 allow 규칙이 있어도 훅이 먼저 돈다, §4.1):
  1. 대상 키: `file_path`(Write·Edit·MultiEdit), `notebook_path`(NotebookEdit). 없거나 문자열이 아니거나 절대 경로가 아니면 deny.
  2. 경로 성분에 `..`이 있거나 NUL·제어 문자가 있으면 deny.
  3. 링크 해석(GUARD3 #55 M2). 성분의 "있음"은 링크를 따라가지 않는 `lstat`(Rust `symlink_metadata`)으로만 판정한다(`exists`·`metadata`·`canonicalize` 실패를 "없음"으로 쓰지 않는다. 끊어진 링크가 "없음"으로 보여 밖으로 쓰이기 때문).
     - 파일 시스템 루트(`/`)부터 입력 경로의 성분을 하나씩 걷는다. 성분이 심볼릭 링크면 대상을 읽어(`readlink`) 이어 붙이고 처음부터 다시 걷는다. 대상이 상대 경로면 **링크가 있는 폴더** 기준, 절대 경로면 루트 기준이다. 이어 붙인 뒤 생기는 `..`·`.`은 문자열로 접지 않고 그 단계에서 `lstat`으로 다시 걷는다(`link -> sublink/..`처럼 `sublink`가 링크면 문자열로 접은 경로와 실제 경로가 다르다. 입력 경로의 `..`은 2번에서 이미 deny, GUARD3 #55 L4)(링크 40회 넘으면 deny). 링크 대상이 없으면(끊어짐) 그 대상 경로로 계속 걷는다. 즉 쓰기가 실제로 갈 경로를 계산한다.
     - 걷기가 끝난 경로가 세션 작업 폴더(시작 때 `realpath`) **아래**가 아니면 deny. 비교는 성분 단위로 바이트가 같아야 한다. 대소문자만 다른 경로(`/p/WORK` 대 `/p/work`)는 밖으로 보고 deny한다(오탐이지만 안전 쪽이고, 대소문자를 구분하는 볼륨에서는 실제로 다른 폴더라서 무시하면 안 된다). 보호 이름(4번)은 반대로 대소문자를 무시해 더 넓게 막는다.
     - 대상(마지막 성분)이 `lstat`으로 일반 파일이고 링크 수(`nlink`)가 2 이상이면 deny(하드 링크로 밖 파일을 고치는 경로). 대상이 폴더·소켓·FIFO·장치면 deny.
     - `lstat`이 `ENOENT` 외의 오류(권한, `ENOTDIR`, `ELOOP`)면 deny.
  4. 보호 이름(GUARD3 #55 M1·M3). 3번 결과 경로의 작업 폴더 아래 부분에서, **깊이와 상관없이 어느 성분이든** 아래 이름과 맞으면 deny. macOS 기본 APFS는 이름을 **유니코드** 대소문자 접기로 비교하고 `realpath`는 입력 글자를 그대로 돌려주므로, `.CLAUDE`뿐 아니라 `.git/hoo\u212As`(KELVIN SIGN)·`.mcp.j\u017fon`(long s)도 보호 파일과 같은 파일이다. 의존성 없이 다음 규칙으로 맞춘다.
     - ASCII 글자는 대소문자를 무시하고 비교한다.
     - ASCII가 아닌 글자 하나는 **ASCII 영문자(a–z) 1~3개 아무것과도 맞는 자리**로 본다(유니코드 full case folding의 최대 확장이 3글자. 예: `\u212A`→`k`, `\u017f`→`s`, `\ufb01`→`fi`이라 `con\ufb01g`도 `config`로 본다). 이 규칙으로 보호 이름과 맞을 수 있으면 deny한다. 보호 이름의 `.`은 비ASCII 자리와 맞지 않으므로 한글 같은 일반 비ASCII 이름은 `.git` 바로 아래(`hooks`·`config` 자리)에서만 막히는 오탐이 생기고, 안전 쪽이라 수용한다.
     - 유니코드 정규화(NFC/NFD) 차이도 위 자리 규칙이 덮는다(결합 문자도 ASCII가 아닌 글자로 센다).
     - 보호 이름:
       - 성분 `.claude` → 그 아래 전부(설정에 allow 규칙·훅을 넣는 경로)
       - 마지막 성분 `.mcp.json`
       - 성분 `.git` 다음 `hooks` → 그 아래 전부, 성분 `.git` 다음 마지막 성분 `config` (하위 폴더의 저장소·서브모듈 `sub/.git/hooks`·`sub/.git/config` 포함)
     - `CLAUDE.md` 같은 일반 문서는 막지 않는다. 이 목록은 Claude Code 권한과 git이 즉시 실행하는 경로만 다룬다(완전하지 않음, §12).
  5. 검사와 실제 쓰기 사이의 경쟁(TOCTOU)은 남는다(§12). 같은 턴의 다른 도구가 링크를 바꾸는 경우뿐이고, 그 도구도 이 검사를 거친다.
- 작업 폴더 **안** 쓰기는 사용자 allow 규칙(예: `Edit(**)`)이 있으면 사람에게 묻지 않고 실행될 수 있다. 사용자가 자기 Claude Code에 직접 둔 규칙이므로 수용한다(§12). 엔진은 `tool_use`를 도구 카드로 모두 표시하므로 "모든 쓰기를 보여 준다"는 지키고, "모든 쓰기를 묻는다"는 약속하지 않는다.
- 사용자 자신의 훅은 그대로 돈다(설정을 건드리지 않음). 우리 deny가 다른 훅의 allow보다 우선하는지 [확인 필요, T5].

### 4.3 승인 UI (permission prompt tool)

- `bridge-mcp`는 MCP 도구 `approve` 하나만 낸다. 입력(도구 이름·입력)을 엔진에 넘기면 엔진은 shell-guard를 한 번 더 돌린 뒤 기존 RF Code 승인 흐름(ACP `session/request_permission`)으로 사용자에게 묻는다.
- 직접 호출 거절(개정 B, GUARD3 #53 L1): 브리지는 `approve`의 `tool_name`이 `mcp__rfcode__`로 시작하면 사람에게 묻지 않고 deny. 훅도 같은 이름을 deny한다(§4.2 표). 모델 도구 목록에 `approve`가 보이는지는 T13.
- 실제 호출 결속(GUARD3 #53 L2): `approve`는 §4.5의 장부 항목과 짝이 맞을 때만 사람에게 묻는다. 짝이 없으면 deny(가짜 승인 질문 방지).
- 응답: 허용 `{"behavior":"allow","updatedInput":<받은 입력 그대로>}`, 거절 `{"behavior":"deny","message":"RF Code에서 거절됨"}`. 기본값·시간 초과(10분)·앱 연결 끊김은 거절.
- "항상 허용"은 1차에 두지 않는다. `updatedPermissions`가 사용자 Claude 설정 파일에 규칙을 쓰는 경로가 되기 때문이다.
- 사용자 상호작용이 필요한 MCP 도구에 prompt tool이 `allow`를 돌려도 Claude Code가 deny로 바꾼다(v2.1.199+, cli-reference). 그런 도구는 1차 미지원.

### 4.4 사후 대조 (훅이 꺼진 환경 탐지)

- 관리형 설정(`allowManagedHooksOnly` 등)이 우리 훅을 막을 수 있다 [확인 필요, T5]. 엔진은 `assistant`의 각 `tool_use.id`에 대해 훅 브리지 호출을 받았는지 장부로 대조한다. `tool_result`가 왔는데 훅 기록이 없으면 `guard_bypassed`: 즉시 취소(§10), 이 세션에서 공급자 정지, 사용자에게 알림.
- 이 대조는 탐지다(그 1건은 이미 실행됐을 수 있다). 예방은 §4.2 `onFailure:"block"`이 맡는다. 잔여 위험은 §12.
- 장부 소비(개정 B, GUARD3 #52 L3): 장부 항목은 `tool_result`를 대조한 뒤 지운다. 같은 `tool_use_id`의 `tool_result`가 두 번 오면 두 번째는 기록 없음이므로 `guard_bypassed`. 장부 상한 4096건. 상한에 닿으면 새 훅 요청은 장부에 적지 않고 deny한다(fail-closed, 세션은 유지. GUARD3 #55 L3). 턴이 끝나면(`result`) 남은 hooked·asked 항목은 지운다(중단된 턴·위조 기록이 쌓이지 않음). 그 뒤 같은 id의 `tool_result`가 오면 `guard_bypassed`. 정상 턴의 대기 중 호출은 수십 건을 넘지 않음 [추정].

### 4.5 브리지 결속 (개정 B, GUARD3 #52 L1)

- 전제: 결속 값(`RF_BRIDGE_KEY`)은 **같은 사용자 권한의 프로세스에게 비밀이 아니다.** `claude`의 env는 Bash 도구의 자식에게 상속되고, env에서 빼서 `--mcp-config`·`--settings`에 넣어도 `ps`로 argv가 보이며, 0700 폴더의 파일도 같은 사용자는 읽는다. 따라서 "키를 숨긴다"가 아니라 "키를 가져도 할 수 있는 일이 없다"로 설계한다.
- 소켓 상대 pid 확인(`LOCAL_PEERPID`/`getpeereid`)은 채택하지 않는다: (1) 허용된 Bash 명령도 `claude`의 자손이라 "claude 그룹 안의 프로세스"로 구분되지 않고, (2) 그 명령이 `rf-engine bridge-hook`을 직접 실행하면 실행 파일 경로 검사도 통과하며, (3) 엔진은 `unsafe_code = "forbid"`라 새 의존성이 필요하다. 진단 로그용으로도 넣지 않는다.
- 결속 규칙(엔진, 브리지 서버 쪽):
  1. 훅 요청: `tool_use_id`가 `toolu_`로 시작하고 영숫자·`_`만, 길이 상한 그대로. 장부에 `{tool_use_id → (tool_name, 입력 지문, 상태=hooked)}`로 기록. 같은 id가 다시 오면 기존 항목을 바꾸지 않고 deny(재기록 금지). 입력 지문 = 정규화 JSON의 SHA-256. 정규화: 객체 키를 바이트 순으로 정렬, 공백 없음, 문자열은 받은 그대로(유니코드 정규화 안 함), 숫자는 `serde_json::Value`가 다시 쓰는 표현 그대로(GUARD3 #55 L1). 같은 호출의 훅 입력과 `tool_use.input`이 이 규칙으로 일치하는지는 T13이며, 다르면 정상 호출이 `guard_bypassed`로 끝나는 오탐(안전 쪽)이다.
  2. `tool_result` 대조(§4.4): id가 장부에 있고 **스트림 `tool_use`의 이름·입력 지문과 장부 값이 같아야** 통과. 다르면 `guard_bypassed`. 위조자가 키로 장부에 먼저 써도, 실제 호출과 내용이 다르면 탐지되고, 같으면 실제 호출이 훅을 거친 것과 동등하다.
  3. 승인 요청: `tool_use_id`가 오면 그 id의 장부 항목(상태 hooked)과 이름·지문이 같아야 한다. id가 오지 않으면(실제 모양 T13) 같은 이름·지문의 hooked 항목이 정확히 1건일 때만. 짝이 맞으면 상태를 asked로 바꿔 한 번만 묻는다. 그 밖은 deny. 가짜 승인 질문은 실제로 대기 중인 같은 호출과 똑같은 내용일 때만 뜨므로 사람에게 새 정보가 아니다.
- 보조(심층 방어, 완전하지 않음을 명시): shell-guard가 `RF_BRIDGE_` 문자열, 인자 없는 `env`·`printenv`·`export -p`·`set`·`declare -p`, `/bin/ps`·`ps`의 `e`/`-E` 옵션, 세션 소켓 폴더 경로를 담은 명령을 거절한다. 목적은 키가 모델 대화(곧 서버 기록)에 찍히는 일을 줄이는 것이고, 경계는 위 결속 규칙이다.
- 키는 세션마다 새로 만들고(32바이트 난수) 프로세스 종료 때 폐기한다(현행 유지).

## 5. 탐지·검사·버전·미설치 안내

### 5.1 탐지 순서 (macOS)

1. RF Code 설정의 사용자 지정 경로(절대경로만).
2. `~/.local/bin/claude`(공식 네이티브 설치. `~/.local/share/claude/versions/`로의 심볼릭 링크, setup 문서).
3. `/opt/homebrew/bin/claude`, `/usr/local/bin/claude`(Homebrew).
- 로그인 셸을 띄워 PATH를 얻지 않는다(사용자 rc 파일 실행 위험). 앱의 PATH도 쓰지 않는다.
- npm 전역 설치(Node 스크립트)는 1차 미지원: 실행에 `node`가 PATH에 있어야 해 GUI에서 불안정하다. 이 경우 네이티브 설치 안내를 보인다.

### 5.2 실행 파일 검사 (spawn 전, 매번)

- 심볼릭 링크를 끝까지 풀고, 최종 대상이 일반 파일, 소유자가 현재 사용자 또는 root, 그룹·기타 쓰기 없음, 상위 폴더도 그룹·기타 쓰기 없음, Mach-O 매직. 실패 → `claude_code_unsafe`.
- 서명 검사는 하지 않는다(설치 방식별 서명 여부 [확인 필요]). 사용자 소유 파일 실행은 사용자가 터미널에서 `claude`를 실행하는 것과 같은 신뢰 수준이다.

### 5.3 최소 버전

- 탐지 때 `claude --version`을 5초 제한, 빈 env(허용 목록)로 1회 실행하고 첫 토큰을 semver로 해석. 경로·mtime 키로 캐시.
- 최소 **2.1.302**. 근거: `-p`가 Manual에서 시작(2.1.302), 훅 `onFailure`(2.1.295), prompt tool의 상호작용 MCP 도구 allow→deny(2.1.199). 미만이면 `claude_code_version_unsupported`, 안내 "터미널에서 `claude update`". 상한은 두지 않는다(모르는 type 버림·시작 검사로 호환).

### 5.4 상태 화면 (SWIFT·PIXEL)

- "Claude Code 감지됨(버전, 경로)" / "Claude Code가 설치되어 있지 않습니다" + 공식 설치 안내 https://code.claude.com/docs/en/setup + "다시 찾기", "경로 직접 지정" / "버전이 낮습니다".
- 인증 실패(`api_retry.error`의 `authentication_failed` 등)는 `claude_code_signin_required`: "터미널에서 `claude`를 실행해 로그인한 뒤 다시 시도하세요". 구독·요금제 문구는 쓰지 않는다(개정 3).

## 6. 사용자 설정·자격 증명 불가침 (GUARD HIGH)

- RF Code(앱·엔진·브리지)는 다음을 읽지도, 복사하지도, 쓰지도 않는다: `~/.claude/`, `~/.claude.json`, `CLAUDE_CONFIG_DIR`, 프로젝트 `.claude/`, Claude Code 키체인 항목, 세션 기록(`~/.claude/projects/`).
- 대화 표시용 기록은 스트림에서 받은 것만 RF Code가 자체 저장한다. `--resume`은 Claude Code가 자기 기록을 읽는 것이다.
- 로그인 여부를 미리 알려고 `claude auth status` 등을 부르지 않는다. 실패는 §5.4로 안내한다.
- 시험: 가짜 HOME에서 엔진 프로세스의 위 경로 접근 0건(T9).

## 7. 오류 코드 (앱 계약 추가, SWIFT 영향)

- 이전 초안의 `cli_not_found`·`cli_version_unsupported`·`cli_unsafe`·`sidecar_unavailable`·`auth_mode`·`tools_not_isolated`·`agent_failed`는 폐기(머지 전이라 영향 없음. ADR 0003의 `tools_not_isolated`는 그쪽에 남음).
- 추가: `claude_code_not_found`, `claude_code_unsafe`, `claude_code_version_unsupported`, `claude_code_unsafe_mode`, `claude_code_bridge_unavailable`, `claude_code_signin_required`, `claude_code_account_issue`, `guard_bypassed`, `claude_code_failed`.
- `api_retry.error` 매핑(headless 문서 값): `rate_limit`·`overloaded` → 기존 `rate_limit_exceeded`, `authentication_failed`·`oauth_org_not_allowed` → `claude_code_signin_required`, `billing_error`·`account_on_hold` → `claude_code_account_issue`, 그 밖 → 재시도 표시만, 최종 실패는 `claude_code_failed`. 문장 매칭 없음.
- 원문(stderr, 오류 문장, 결과 본문)은 앱으로 보내지 않는다. 시험: 픽스처가 키 모양 문자열·경로를 섞은 오류를 내도 엔진 stdout·로그에 0건(T8).

## 8. 동봉 없음과 VerifyBundle

- 앱 `Contents/Helpers/`에는 `rf-engine`만 있다(ADR 0001). VerifyBundle은 "Helpers 목록 밖 파일 = 실패"이고, `claude*`·`*.node`·`node_modules`·`bun`은 명시 금지(GUARD HIGH: 동봉 흔적).
- 저장소에 만들지 않는다: `sidecar/claude-agent/`, SDK lock, SDK용 `.gitignore` 항목, `agent-versions.json`, THIRD_PARTY_NOTICES의 Anthropic 항목.
- 이전 초안의 `allow-jit` 예외·서명 허용 목록·크기 권고는 이 공급자에서 사라진다(codex 동봉은 ADR 0003). 크기 증가 0.

## 9. Windows 차이 (1차는 빌드만)

| 항목 | macOS | Windows |
|---|---|---|
| 탐지 | §5.1 | `%USERPROFILE%\.local\bin\claude.exe`, WinGet 설치 경로 [확인 필요, T11]. `.cmd`·npm은 미지원 |
| 실행 파일 검사 | 소유자·쓰기 비트·Mach-O | PE 매직, 사용자 프로필 아래 또는 Program Files. ACL [확인 필요] |
| 훅 | exec 형식 + `onFailure:"block"` | 같음(`rf-engine.exe` exec 형식). 공식 문서: Windows 가드 훅은 `onFailure:"block"` 필수(없으면 Git Bash 유무에 따라 실패 시 통과) |
| 브리지 | Unix 소켓 0600 | 이름 있는 파이프, 현재 사용자만 허용하는 DACL |
| 셸 도구 | `Bash` | Git for Windows가 없으면 `PowerShell` 도구(setup 문서). shell-guard가 PowerShell을 판정하기 전까지 `PowerShell` 호출은 훅이 deny |
| 취소 | SIGINT | stdin 닫기 우선, CTRL_BREAK [확인 필요] |
| 종료 | 프로세스 그룹 killpg | Job Object(`KILL_ON_JOB_CLOSE`) |

## 10. 취소와 종료

- 취소(ACP cancel): `claude` 프로세스에 SIGINT(그룹 아님). 공식: SIGINT는 진행 중 턴을 끝내고 기록한다. 대기 중 승인 요청은 브리지에 거절을 먼저 돌려준다. 5초 안에 `result`가 없으면 아래 종료.
- 종료: stdin 닫기(공식: 입력이 끝나면 대기 중 승인 요청을 취소) → 2초 → 그룹 SIGTERM(공식: 실행 중 Bash 프로세스 트리 종료, 종료 코드 143, 진행 중 턴은 기록 안 됨) → 2초 → 그룹 SIGKILL. 소켓·임시 폴더 삭제.
- 비정상 종료(예상 밖 종료 코드, 줄 상한, 해석 실패): `claude_code_failed`, 다음 턴은 `--resume`으로 새 프로세스.

## 11. 확인 방법 (가짜 `claude` 픽스처만, 실제 Claude Code·실계정 없음)

| # | 내용 | 방법 | 담당 |
|---|---|---|---|
| T1 | 탐지 순서·링크 해석·검사 실패(쓰기 비트, 스크립트, 타 소유자) | 임시 폴더 픽스처 | FORGE |
| T2 | 입력 user 메시지 스키마 | SDK 타입 문서 대조, 픽스처가 스키마 검증 | FORGE |
| T3 | argv가 §3.1과 정확히 같음, 금지 플래그 0건 | 픽스처가 argv 기록 | FORGE |
| T4 | 녹화 스트림 재생: 텍스트·도구·재시도·결과·모르는 type | 합성 녹화 파일 | FORGE |
| T5 | 우리 훅 deny 우선순위, 관리형 설정이 훅을 끄는 경우 | 공식 문서 대조(없으면 미확인 유지), 대조 장부는 픽스처 | ARCH·FORGE |
| T5b | 쓰기 경로 검사(§4.2): 밖 절대경로·`..`·상대경로·심볼릭 링크 탈출·하드 링크·`.claude/`·`.mcp.json`·`.git/hooks` → deny, 안쪽 일반 파일 → 결정 없음. #55 추가: `.CLAUDE/settings.json`·`.Git/hooks/pre-commit`·`sub/.git/config`·`sub/.claude/settings.json` → deny, #55 M3: `.git/hoo\u212As/pre-commit`·`.git/hook\u017f/x`·`.mcp.j\u017fon`·`.git/con\ufb01g` → deny, `보고서.md`·`설정/config.txt` 같은 일반 비ASCII 이름 → 결정 없음, `.git/설정` → deny(수용한 오탐), L4: 상대 링크 대상(`a -> ../b`)·`link -> sublink/..`(sublink가 밖을 가리키는 링크) 기준 폴더 확인, 끊어진 링크 대상(대상이 밖) → deny, 상위 폴더 성분이 끊어진 링크(대상이 밖) → deny, 끊어진 링크 대상이 안쪽 → 결정 없음, 링크 순환 → deny | 임시 작업 폴더 픽스처(대소문자 구분 안 하는 기본 볼륨에서) | FORGE |
| T7b | 결속(§4.5): 재기록 deny, 지문 불일치 `tool_result` → `guard_bypassed`, 같은 id 두 번째 `tool_result` → `guard_bypassed`, 짝 없는 approve·`mcp__rfcode__*` approve → 사람에게 묻지 않고 deny, 장부 상한, shell-guard 보조 규칙 | 픽스처가 키를 가진 가짜 클라이언트로 소켓에 직접 접속 | FORGE |
| T6 | 승인 왕복: 허용·거절·시간 초과·앱 끊김, `updatedPermissions` 0건 | 픽스처가 `bridge-mcp`를 실제로 띄움 | FORGE |
| T7 | `guard_bypassed`: 훅 기록 없는 `tool_result` → 취소 | 픽스처 | FORGE |
| T8 | 원문·키 모양 문자열 비누출 | 픽스처 | FORGE |
| T9 | `~/.claude*` 접근 0건 | 가짜 HOME + 파일 접근 감시 | FORGE·GUARD |
| T10 | SIGINT → 종료 계단, 손자 프로세스 0, 소켓 정리 | 픽스처가 손자를 띄움 | FORGE |
| T11 | Windows 경로·취소 | 빌드만, 문서 대조 | FORGE·ARCH |
| T12 | VerifyBundle: Helpers에 `claude*`·`node_modules` 있으면 실패 | 변조 번들 | SWIFT·BUILD |
| T13 | 실제 Claude Code와의 왕복(훅·prompt tool·init 실제 모양). 개정 B 추가: 모델 도구 목록에 `mcp__rfcode__approve`가 보이는지·모델이 직접 부르면 훅·브리지가 deny하는지, prompt tool 입력에 `tool_use_id`가 있는지, `tool_use` 출력이 훅보다 먼저 오는지, MCP 시간 초과·오류·서버 종료 때 deny로 끝나는지, 서브에이전트 호출에도 훅이 도는지, #55 L1: 같은 호출의 훅 `tool_input`과 스트림 `tool_use.input` 지문 일치(사용자 훅이 `updatedInput`을 돌려주는 경우 포함) | 실계정 E2E만, 출시 전 CEO 결정 | — |

## 12. 남은 위험

- T13 전까지 stream-json·MCP 승인 응답 모양은 공식 문서 기준이다. 최소 버전·모르는 type 버림·시작 검사로 줄인다.
- 관리형 설정이 우리 훅을 막는 환경에서는 §4.4가 탐지만 한다. 그 환경에서도 승인 필요 호출은 prompt tool을 거치고, 사용자 allow 규칙에 걸린 호출만 shell-guard를 건너뛸 수 있다(첫 1건).
- 사용자 Claude Code의 자체 설정(allow 규칙, 자동 업데이트, 모델)은 RF Code가 통제하지 않는다. 의도된 범위다(개정 3).
- 개정 B 수용 위험: (1) 작업 폴더 안 쓰기는 사용자 allow 규칙이 있으면 묻지 않고 실행된다(표시는 됨). §4.2 보호 목록은 Claude Code 권한 파일과 git 즉시 실행 경로만 다룬다. 다음 명령 때 실행되는 다른 파일(`core.hooksPath`가 가리키는 폴더, `.husky/`, `.envrc`, `.vscode/tasks.json` 등)은 막지 않는다(GUARD3 #55 L2). (2) 경로 검사의 TOCTOU. (3) 결속 값은 같은 사용자 프로세스가 읽을 수 있다. 할 수 있는 일은 실제 호출과 똑같은 장부 기록·승인 질문뿐이다. (4) Bash 명령이 작업 폴더 밖에 쓰는 것은 shell-guard 범위이며 이 개정에서 바뀌지 않는다.
- 약관: 사용자 본인 계정으로 로그인된 Claude Code를 제3자 GUI가 구동하는 것의 지위는 [확인 필요]. 출시 게이트, 변호사 확인 권고. 확인 전 홍보에 "Claude 구독 사용" 문구 금지.

## 13. 작업 분담 (각 PR 400줄 이하)

1. ARCH: 이 ADR(PR #31 재작성).
2. FORGE: `engine-rust/src/provider/claude_code/` — 탐지·검사·버전(§5), spawn·env(§2), 스트림 해석(§3), 브리지 하위 명령·소켓(§4), 취소·kill(§10), 오류(§7). T1~T10. #27 위에 쌓는다.
3. FORGE2: Claude 쪽 작업 없음(TS 사이드카 종료, 개정 4). ADR 0003 Codex 먼저.
4. SWIFT: Claude 전용 로그인·키 입력 화면 제거(기존 BYOK·OpenAI 호환 API 키 입력 화면은 유지), "감지됨/미설치" 상태 화면, §7 안내, VerifyBundle T12. #30 이후.
5. PIXEL: 상태 화면·경로 지정·설치 안내 목업. 구독 문구 없음.
6. BUILD: Helpers 목록 고정, 동봉 흔적 검사.
7. GUARD: HIGH = 동봉 흔적, 권한 우회·전체 허용 플래그, 사용자 Claude 설정·자격 증명 접근.
8. FORGE(개정 B): §15 작업 지시.

## 14. CEO 결정 필요

1. 약관 확인(§12)을 출시 게이트로 둘지(변호사 또는 Anthropic 문의).
2. 출시 전 실계정 E2E(T13) 시행 여부.
3. npm 설치본 지원 여부(1차 미지원 권고).

## 15. FORGE 작업 지시 — 브리지 보안 경계 (개정 B, 1.0 공개 전 필수)

공통: `engine-rust/src/provider/claude_code/` 안, PR마다 400줄 이하, 실제 Claude Code·실계정 금지(픽스처만), argv 허용 목록(§3.1)은 바꾸지 않음, 새 crate는 sha2 외 금지(이미 있으면 그대로), `unsafe` 금지, 리뷰는 GUARD3.

- B1. 훅 판정표와 쓰기 경로 검사(§4.2). `bridge.rs`의 `guard()`를 표대로 확장하고, 경로 검사는 새 모듈 `write_scope.rs`(작업 폴더 `realpath`는 세션 시작 때 1회, `Bridge::start` 인자로 받음). `mcp__rfcode__*` deny 포함. 시험 T5b.
- B2. 결속과 장부(§4.4·§4.5). 장부를 `HashSet<String>`에서 `HashMap<id, Entry{tool, digest, state}>`로 바꾸고 재기록 deny, `check_result(id, tool, input)`로 지문 대조 후 삭제, 상한 4096. `child.rs`의 `approve()`는 받은 `tool_use_id`가 있으면 함께 보냄. 브리지 `approve`는 `mcp__rfcode__` 접두 deny → 장부 짝 확인 → 사람에게 묻기. 시험 T7b(키를 가진 가짜 클라이언트가 소켓에 직접 접속하는 경우 포함).
- B3. shell-guard 보조 규칙(§4.5 보조). `tools/guard/shell/`에 거절 규칙 추가, 기존 시험이 통과해야 함. 통과 예시도 시험에 둔다(`echo hello`, `ls -la`, `git status`는 계속 통과).
- 순서: B2 → B1 → B3(B2가 장부 모양을 바꾸므로 먼저). 각 PR 본문에 대응 절과 GUARD3 지적 번호(#52 L1·L2·L3, #53 L1·L2)를 적는다.
- 완료 조건: `cargo fmt --check`, `clippy --all-targets -D warnings`, `cargo test` 통과, 돌연변이 예시(지문 비교 제거, 장부 삭제 제거, `mcp__rfcode__` 검사 제거, 경로 `realpath` 생략)를 시험이 잡는지 PR 본문에 기록.
- 범위 밖: T13 항목(실계정), Windows 경로 검사(1차 빌드만, §9), Bash의 작업 폴더 밖 쓰기 판정.
