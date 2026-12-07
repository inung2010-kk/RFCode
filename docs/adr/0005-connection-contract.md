# ADR 0005: 연결 방식 3종 — 앱↔엔진 계약, 비밀 전달, 출시 차단 잠금

- 상태: 제안(ARCH, 2026-12-03). 개정 1: GUARD3 #59(6167295549) M1·L1~L5 반영.
- 기준: main(#55 병합 뒤). ADR 0001 §5(엔진이 키체인 소유), ADR 0002(claude_code), ADR 0003(codex_app_server), RF-ENGINE-ARCH v1.5 §2.2·§3.6(BYOK, `_rf/*` 이름)을 하나의 계약으로 묶는다. 앞 문서와 다르면 이 문서가 연결 계약에 한해 우선한다(§8에 바뀐 점).
- 범위: 연결 고르기·상태·끊기 메시지, 비밀의 저장·전달 경로, 출시 차단 조건이 닫히기 전 잠금. 화면 문구·배치는 PIXEL, 화면은 SWIFT(R-D3), 엔진 구현은 FORGE2(연결 계층)·FORGE(claude_code 잠금 해제 조건).
- 소비자: `apps/macos/Sources/RFEngineKit/Transport/OutgoingMethod.swift`에 이미 있는 이름(`_rf/listConnections`, `_rf/setConnection`, `_rf/connectKey`, `_rf/disconnect`, `_rf/login`)을 그대로 쓰고, 알림 1개(`_rf/connection`)만 더한다.

## 1. 결정

1. 연결 종류(`kind`)는 4개다: `byok`, `preset`(E13c), `codex_app_server`, `claude_code`. 엔진이 종류 목록·상태·잠금의 **유일한 기준**이다. 앱은 엔진이 준 값만 그린다.
2. 상태는 3개다: `none`(연결 없음), `ready`(준비됨), `error`(오류, 코드 1개). 엔진 프로세스 자체의 재시작·정지는 지금처럼 앱 쪽 `ConnectionSummary.restarting/stopped`가 맡고 이 계약에 넣지 않는다.
3. 비밀은 엔진만 가진다. 앱→엔진은 사용자가 입력한 순간 JSON-RPC(stdin) 1회, 엔진→자식 프로세스는 env 1개뿐이다. argv·로그·파일·응답에는 비밀이 없다(§4).
4. 출시 차단 조건이 열린 종류는 **엔진이 거절**한다(release 빌드에서 앱이 풀 방법 없음). 앱은 잠긴 행을 보여 주기만 한다(§5).
5. 기본 연결은 없다. 첫 실행·끊은 뒤에는 `none`이고, `session/prompt`는 지금처럼 `_rf/error {code:"no_connection"}`(main `prompt.rs`)다.

### 1.1 버린 안

- 종류별 메서드 묶음(ADR 0003 §9의 `_rfcode/chatgpt/*`를 종류마다 반복): 앱이 종류마다 다른 상태 기계를 갖게 된다. 공통 4개 + 종류별 `params`로 바꾼다. 계정 관리처럼 ChatGPT에만 있는 것만 `_rf/chatgpt/*`로 남긴다(§8).
- 앱이 키체인에서 읽어 엔진을 띄울 때 env로 넘기기(RF-ENGINE-ARCH "2안"): 앱 프로세스가 매 실행 비밀을 메모리에 들고, 터미널 모드에 저장 경로가 둘이 된다. 버린다(ADR 0001 §5 유지).
- 앱이 기능 플래그로 숨기기만: 앱을 고치거나 다른 클라이언트(터미널 모드)를 쓰면 열린다. 잠금은 엔진에 둔다.

## 2. 메시지

모든 `params`·`result`는 객체다. 모르는 필드는 엔진이 거절(`invalid_params`)한다. 비밀이 아닌 필드만 로그에 쓸 수 있다(§4.3).

### 2.1 UI → 엔진 (요청)

| 메서드 | params | result | 비고 |
|---|---|---|---|
| `_rf/listConnections` | `{}` | `{kinds:[Kind], active: Status}` | 앱 시작·설정 열 때. 부작용 없음(탐지는 캐시 사용, §2.4) |
| `_rf/setConnection` | `{kind, params}` | `Status` | 고르기. 이전 연결은 진행 중 턴을 취소하고 바꾼다. 같은 값이면 재검사 |
| `_rf/connectKey` | `{kind:"byok", secret}` | `Status` | BYOK 키 입력 1회. `secret`은 §4.1 |
| `_rf/login` | `{kind:"codex_app_server", localId?}` | `{}` | ChatGPT 로그인 시작(ADR 0003 §3). 끝은 `_rf/connection` 알림 |
| `_rf/disconnect` | `{kind}` | `Status` | 그 종류 연결 해제 → `none`. 저장 비밀 삭제 여부는 §2.3 |

`kind`별 `params`(`_rf/setConnection`):

| kind | params | 규칙 |
|---|---|---|
| `byok` | `{baseUrl, model}` | 사용자가 입력한 주소. `presetId` 금지. 키는 따로 `_rf/connectKey` |
| `preset` | `{presetId, model}` | 동봉 프리셋(RF-ENGINE-ARCH §3.6). `baseUrl` 금지. 처리는 아래 E13b·E13c |
| `codex_app_server` | `{localId, model?}` | 로그인된 계정만. 없으면 `error/chatgpt_signin_required` |
| `claude_code` | `{model?}` | 비밀 없음. 사용자가 터미널에서 로그인한 Claude Code를 탐지(ADR 0002 §5) |

프리셋(E13b·E13c, #82 LOW): 프리셋은 `byok`와 다른 종류 `preset`이다(E13c). 저장은 `{kind:"preset", params:{presetId, model}}` 그대로 하고 주소는 저장하지 않는다. 엔진은 build할 때마다(고르기, 시작 복원, 매 턴) 앱 번들의 `presets.json`을 무결성 확인(E13a) 뒤 읽어 주소를 찾는다. 주소는 Status·응답·저장 파일에 나가지 않는다. 고를 때 모르는 id는 `invalid_params`, 무결성 실패(번들 밖 실행 포함)는 `preset_integrity_failed`로 거절하고 아무것도 바꾸지 않는다. 복원·턴에서 실패하면 같은 코드로 `error`가 되고 저장 값은 남는다. 터미널 `rf-code connect --preset`도 같은 `preset {presetId, model}`로 고른다.

옛 저장분 이전(E13c): E13b까지는 프리셋이 `{kind:"byok", params:{presetId, model}}`로 저장됐다. 엔진은 시작 복원 때 `byok`이면서 `presetId`만 있고 `baseUrl`이 없는 값을 `preset`으로 읽고, 새 형태로 한 번 다시 쓴다(0600, 원자적 교체). 쓰기에 실패하면 이번 실행은 이전된 값으로 동작하고 다음 시작에 다시 쓴다. `presetId`와 `baseUrl`이 함께 있는 값은 검사에서 거절돼 저장이 지워진다(#74 L1과 같음). 앱이 `_rf/setConnection`에 `byok {presetId}`를 보내면 `invalid_params`다(이전은 저장 파일에만 적용).

키(설계, BYOK 키 구현 E-C2 때 적용): 키체인 항목은 `byok`(사용자 주소)와 `preset`의 `presetId`별로 나눈다. 한 목적지에 준 키가 다른 목적지로 가지 않게 하기 위해서다. `_rf/connectKey`의 `kind`는 `byok`·`preset` 중 지금 고른 종류를 따른다.

### 2.2 엔진 → UI (알림)

- `_rf/connection` = `Status`. 상태가 바뀔 때마다(고르기, 키 저장, 로그인 끝, 토큰 갱신 실패, 탐지 실패, 끊기). 요청 결과와 같은 값이면 보내지 않아도 된다. 순서: `seq`는 엔진 프로세스 전체에서 증가하고(요청 결과의 `Status`도 같은 수열), 앱은 마지막으로 받은 `seq` 이하의 `Status`는 종류와 무관하게 버린다. 엔진이 다시 시작하면 `listConnections` 결과로 초기화한다(#59 L4).
- 기존 `_rf/error`는 **턴 오류**(공급자 429 등)만 나른다. 연결 상태 오류는 `_rf/connection`으로 간다.

### 2.3 타입

```
Kind   = { kind, available: bool, locked: null | "release_gate" | "unsupported_platform",
           label,                      // label: 표시용 짧은 이름, 비밀·경로 없음
           signedIn?: bool }           // codex_app_server 행이 잠기지 않았을 때만
Status = { seq, kind: null | kind, state: "none" | "ready" | "error",
           code?: string,              // state=error일 때만, §3 목록
           model?: string, account?: string, keyHint?: string }
```

- `signedIn`(#81 LOW-2): 활성 여부와 별개로 ChatGPT에 로그인된 계정이 있는지. 엔진 데이터 폴더 `chatgpt/accounts.json`(ADR 0003 §4.2)에 `signed_in: true`인 계정이 하나라도 있으면 true. 그 파일만 보고 키체인·네트워크는 보지 않는다(서버 쪽 폐기는 실제로 쓸 때 `chatgpt_*` 오류로 드러남). 잠긴 행에는 넣지 않고(잠긴 종류의 저장소를 읽지 않음), 다른 행에는 없다. 앱은 없으면 false. 계정 이름·메일·ID·토큰·개수는 넣지 않는다.
- `account`: codex는 계정 표시 이름(ADR 0003 `label`), 나머지 없음. 메일 주소는 넣지 않는다(화면이 필요하면 `_rf/chatgpt/accounts/list`).
- `keyHint`: BYOK 키 끝 4자리. 키가 12자 미만이면 없음.
- `_rf/disconnect`: `byok`는 키체인 항목 삭제, `codex_app_server`는 ADR 0003 §9 로그아웃(원격 폐기 포함)과 같지 **않다** — 끊기는 활성 연결만 내리고 계정 토큰은 남긴다. 토큰 삭제는 `_rf/chatgpt/accounts/signOut`. `claude_code`는 사용자 자격 증명을 건드리지 않는다(ADR 0002 §6).

### 2.4 상태 기계

```
none ──setConnection/login 성공──▶ ready ──갱신 실패·탐지 실패·키 거절──▶ error
  ▲                                  │                                    │
  └────────────── disconnect ────────┴──────── setConnection(재시도) ──────┘
```

- `ready`는 "모델을 부를 수 있다고 엔진이 확인한 마지막 시점"이다. BYOK는 키 저장 + origin 묶기까지(네트워크 확인 없음, 첫 턴의 401은 `_rf/error invalid_api_key` + `_rf/connection error/invalid_api_key`). codex는 유효 토큰 보유, claude_code는 탐지·검사·버전 통과.
- claude_code 탐지 결과는 `setConnection` 때와 매 턴 시작 때 다시 확인(ADR 0002 §5.2 "매번")하고, `listConnections`는 마지막 결과를 쓴다.
- 앱 `ConnectionSummary` 매핑(SWIFT): `none`→`.none`, `ready`→`.connected(label, model)`, `error`→ 새 case `.failed(label, code)`(점 error, 문구는 PIXEL) [SWIFT 결정: 새 case 대신 `.stopped` 재사용도 가능하나 "엔진 정지"와 구분이 안 됨].

## 3. 오류 코드 (`Status.code`)

공통: `connection_locked`(§5, 정상 경로에서는 `locked` 행을 고를 수 없어 생기지 않음), `invalid_params`, `storage_failed`(키체인 쓰기·읽기 실패), `invalid_api_key`, `preset_integrity_failed`(presets.json 해시 불일치).
codex: ADR 0003 §7의 `chatgpt_*` 그대로(`chatgpt_signin_required`, `chatgpt_storage_failed` 등).
claude_code: ADR 0002 §7의 `claude_code_*` 그대로.
앱은 모르는 코드를 일반 오류 문구로 보여 준다(엔진이 먼저 코드를 늘려도 앱이 깨지지 않음).

## 4. 비밀: 저장과 전달 경로

| 구간 | BYOK 키 | ChatGPT 토큰 | Claude Code |
|---|---|---|---|
| 입력 | 앱 `SecureField` | 엔진 루프백 OAuth(브라우저) | 없음(사용자 터미널 로그인) |
| 앱→엔진 | `_rf/connectKey` 1회(stdin JSON-RPC), 앱은 보낸 뒤 비움 | 없음 | 없음 |
| 저장 | 엔진이 키체인(ADR 0001 §5) + origin | 엔진이 키체인(ADR 0003 §4.1) | Claude Code 자체 저장소(우리가 읽지 않음) |
| 엔진→사용처 | 엔진 HTTP 헤더(같은 origin만) | 자식 env `ACCESS_TOKEN` 1개 | 없음(`RF_BRIDGE_*`는 비밀 아님, ADR 0002 §4.5) |

### 4.1 앱 쪽 규칙

- `secret`은 `Redacted<String>`(main `Redacted.swift`)으로만 만든다. 화면 상태(`@State`)는 전송 직후 `""`로 비운다. 앱은 키체인·UserDefaults·파일에 비밀을 쓰지 않고 읽기 API도 없다.
- 프로토콜 로그·진단: main `JSONRPCConnection`에는 프로토콜 로그가 없다. 나중에 추가할 때 `_rf/connectKey`의 params는 기록하지 않는다(메서드 이름만, #59 L5).
- 엔진 실행 argv와 env에 비밀을 넣지 않는다(엔진 실행은 지금처럼 고정 인자).

### 4.2 엔진 쪽 규칙

- 비밀 타입은 `zeroize` + `Debug`/`Display`=`<redacted>`(ADR 0001 §5, main `auth/chatgpt.rs`의 `expose()` 패턴). `serde`로 다시 직렬화하지 않는다(`Serialize` 구현 금지).
- 자식 프로세스: `env_clear()` 뒤 허용 목록 + 비밀 env 1개(main `codex_app_server.rs` 130행 방식). argv에는 넣지 않는다. 자식 stderr는 읽고 버린다(길이만 진단).
- `_rf/connectKey` 처리: 파싱 직후 비밀 타입으로 옮기고, stdin 줄 버퍼와 꺼낸 `String`을 `zeroize`한다. serde 내부 복사본이 메모리에 남을 수 있음은 §7 수용 위험(#59 L2). 파싱·검증 오류는 코드(`invalid_params`)만 돌려주고 serde 오류 문구를 응답·stderr에 넣지 않는다(serde 문구는 `unknown variant`·`unknown field` 자리에 입력 값을 담음, #59 L3). 키체인 쓰기 실패면 `storage_failed`이고 메모리에만 두지 않는다(재시작 뒤 조용히 사라지는 키 없음).
- 응답·알림·`_rf/error`·stderr 진단에 비밀·키체인 항목 이름·토큰 일부를 넣지 않는다(`keyHint`만 예외).

### 4.3 시험 (FORGE2·SWIFT, 합성 값만)

| ID | 내용 | 담당 |
|---|---|---|
| C1 | 합성 키 `sk-test-…`로 `connectKey` → 엔진 stderr·프로토콜 로그·사용자 데이터 폴더 전체·응답에서 키 문자열 0건, `keyHint`만 일치. 잘못된 형태(합성 키를 `kind` 값·필드 이름·숫자 자리에 넣기)도 응답·stderr에 키 0건 | FORGE2 |
| C2 | 가짜 codex 자식: argv에 토큰 0건, env에 `ACCESS_TOKEN` 1건, 허용 목록 밖 env 0건 | FORGE2 |
| C3 | 앱: `connectKey` 뒤 `SecureField` 바인딩 값 `""`, `Redacted` 출력 `<redacted>`, 프로토콜 로그에 params 없음 | SWIFT |
| C4 | 키체인 쓰기 실패 주입 → `error/storage_failed`, 다음 실행 `none` | FORGE2 |

## 5. 출시 차단 잠금

### 5.1 규칙

- 엔진에 종류별 잠금 표 `const LOCKS: &[(kind, gate_id)]`를 둔다. 표에 남은 종류는 `listConnections`에서 `available:false, locked:"release_gate"`로 보인다.
- **잠금 검사는 한 지점에서 한다**(GUARD3 #59 M1): 종류의 provider·계정 저장소를 만들거나 여는 함수 하나(`open_kind(kind)`)만 그 종류의 객체를 돌려주고, 이 함수가 먼저 `LOCKS`를 본다. 다른 코드는 provider·저장소를 직접 만들지 않는다(구현은 생성자를 모듈 밖에 공개하지 않아 강제).
- 그래서 메서드 이름과 상관없이 잠긴 종류에 닿는 모든 요청 — `setConnection`, `login`, `_rf/chatgpt/*`(원격 폐기를 부르는 `signOut` 포함), 앞으로 생길 메서드 — 은 아무 것도 실행·저장·네트워크 호출하지 않고 `connection_locked`로 거절한다(claude 탐지, OAuth 루프백 포함).
- 시작 때 저장된 활성 연결을 복원할 때도 `open_kind`를 거친다. 잠긴 종류면 `none`으로 시작하고 저장된 활성 값은 지우지 않는다(잠금이 풀린 빌드에서 다시 복원).
- `session/prompt`는 턴마다 활성 연결을 `open_kind` 결과로만 쓴다. 활성이 잠긴 종류면(복원 실수·버그) 모델을 부르지 않고 `_rf/error {code:"connection_locked"}`.
- 표는 **빌드 시점 상수**다. 설정 파일·env·JSON-RPC로 바꿀 수 없다. 개발 시험용 해제는 기본 꺼진 cargo feature `dev-unlock`과 `cfg(debug_assertions)`가 **둘 다** 켜진 빌드에서만 env `RF_ENGINE_DEV_UNLOCK=<kind>`를 읽는다(`debug_assertions`는 release 프로필에서도 켤 수 있어서 둘로 묶는다, #59 L1). release 빌드에는 이 문자열이 없다(BUILD 검사: `strings`로 0건, 빌드 명령에 `dev-unlock` feature와 `CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS` 없음).
- 앱은 잠긴 행을 회색으로 보여 주고(R-D4 잠금 행 스타일 재사용) 고를 수 없게 한다. 문구는 "곧 제공"류가 아니라 PIXEL이 정한다. 앱이 행을 숨길지 보일지는 PIXEL·NOVA 결정이고, 어느 쪽이든 엔진 거절은 그대로다.
- 터미널 모드(E17)도 같은 엔진 코드를 타므로 같은 잠금이 걸린다.

### 5.2 현재 잠금 (RF-API/docs/RFCODE-RELEASE-GATES.md, 2026-12-03 기준)

| kind | 잠금 근거 | 해제 조건 |
|---|---|---|
| `claude_code` | 게이트 1(#57 L1 check_result·end_turn 스트림 연결), 게이트 2(T13 실계정 지문 일치, CEO 승인), 게이트 3(B1 쓰기 경로 검사 병합) | 세 항목 모두 체크 |
| `codex_app_server` | ADR 0003 §10 대상 조건(소스 공개 / interest form / 1.0 제외 중 CEO 결정) | CEO 결정 (a) 또는 (b) |
| `byok` | 없음 | — |
| `preset` | 없음 | — |

- 게이트 문서에 `codex_app_server` 항목이 없다. ATLAS가 ADR 0003 §10을 게이트 문서에 추가하는 것을 제안한다.

### 5.3 해제 절차

1. ATLAS가 게이트 문서에서 해당 항목을 모두 체크한다(근거 PR 번호 포함).
2. FORGE2가 `LOCKS`에서 그 종류 한 줄을 지우는 PR을 연다(이 PR에는 다른 변경 금지, PR 본문에 체크된 게이트 링크).
3. GUARD3 승인 → CEO 출시 승인 → ATLAS 수동 병합. 잠금 해제는 출시 결정이므로 CEO 승인 없이는 병합하지 않는다.

### 5.4 시험

| ID | 내용 | 담당 |
|---|---|---|
| L1 | release 프로필 빌드: `listConnections`에서 claude_code·codex가 `locked:"release_gate"`, `setConnection`·`login` → `connection_locked`, `_rf/chatgpt/accounts/signOut`·`setActive` → `connection_locked`·네트워크 0회, 가짜 `claude`·가짜 codex 실행 0회, 루프백 포트 열림 0회 | FORGE2 |
| L1b | 복원: 데이터 폴더에 활성 연결 `claude_code`를 저장해 둔 채 release 엔진 시작 → `listConnections.active.state = none`, 가짜 `claude` 실행 0회, 저장 값은 그대로 | FORGE2 |
| L1c | 턴: 시험 전용 주입으로 활성 연결을 잠긴 종류로 둔 채 `session/prompt` → `_rf/error connection_locked`, 모델·자식 호출 0회 | FORGE2 |
| L2 | release 바이너리 문자열에 `RF_ENGINE_DEV_UNLOCK` 0건 | BUILD |
| L3 | debug 빌드 + env 해제 → 그 종류만 열림(다른 종류는 잠김) | FORGE2 |
| L4 | 앱: 잠긴 행 선택 불가, 엔진이 `connection_locked`를 돌려줘도 상태 `none` 유지 | SWIFT(가짜 엔진) |

## 6. 작업 나누기

| 순서 | 담당 | 내용 | 의존 |
|---|---|---|---|
| E-C1 | FORGE2 | 연결 계층: `Status`·`Kind`·`seq`, `listConnections`/`setConnection`/`disconnect`, `LOCKS`·`open_kind` 단일 검사(§5.1), 시작 복원, `_rf/connection` 알림, L1·L1b·L1c·L3 | 없음 |
| E-C2 | FORGE2 | BYOK: `connectKey`·키체인·origin(E13), C1·C4 | E-C1 |
| E-C3 | FORGE2 | codex·claude_code를 연결 계층에 붙임(잠긴 채로), C2 | E-C1, ADR 0002·0003 구현 |
| A-C1 | SWIFT | R-D3 화면 3행 + `ConnectionSummary` 매핑 + 잠긴 행, 가짜 엔진으로 C3·L4 | 이 ADR 병합(엔진 대기 불필요) |
| B-C1 | BUILD | L2 검사를 release 스크립트에 추가 | E-C1 |

각 PR 400줄 이하, 실계정·실토큰 금지.

## 7. 위험·미확인

- 같은 사용자의 다른 프로세스는 자식 env를 읽을 수 있다(ADR 0003 §5.1에서 수용). 키체인도 같은 사용자 위협 모델이다.
- `_rf/connectKey`가 stdin 파이프를 지나는 동안 같은 사용자 프로세스가 엿볼 수 있는지는 파이프 권한상 불가로 본다 [확인 필요: 디버거 붙이기는 hardened runtime으로 막힘, BUILD 확인].
- debug 해제 env가 release에 섞이는 실수는 feature·`debug_assertions` 이중 조건과 L2로 막는다.
- `_rf/connectKey`의 키는 serde 파싱 중간 복사본이 drop 뒤에도 메모리에 남을 수 있다(0으로 덮이지 않음). 같은 사용자 위협 모델 안이라 수용한다(#59 L2).
- ad-hoc 서명 개발 빌드의 키체인 접근 창(ADR 0001 §5)은 그대로다.

## 8. 앞 문서와 바뀐 점

- ADR 0003 §9: `_rfcode/chatgpt/login/start` → `_rf/login {kind:"codex_app_server", localId?}`, 로그인 끝 알림 → `_rf/connection`. 계정 관리(`accounts/list`, `setActive`, `rename`, `signOut`)는 이름공간만 `_rf/chatgpt/`로 바꾼다. `login/cancel`은 `_rf/chatgpt/login/cancel`. [정정, design gaps §6] 로그인 끝은 `_rf/chatgpt/login/ended {attemptId, ok, localId?, code?}`로 알리고, `_rf/connection`은 성공해 활성 연결이 바뀔 때만 온다. `_rf/chatgpt/login/start`는 없다.
- RF-ENGINE-ARCH §2.2: 연결 상태 알림을 `_rf/auth`가 아니라 `_rf/connection`으로 둔다. `_rf/auth`·`_rf/accounts`는 U1(RF Code 요금제)용으로 남긴다.
- 첫 실행 선택지(PRD F1 "2개")는 이 문서에서 3행(잠긴 행 포함)이 된다. 행 수·순서·잠긴 행 표시는 NOVA·PIXEL이 정한다.
- E13c(#82 LOW): 프리셋을 `byok`에서 떼어 `preset` 종류로 둔다(제목의 "3종"은 연결 방식 3가지 — API 키·ChatGPT·Claude Code — 를 뜻하고, API 키 방식이 `byok`·`preset` 두 kind로 나뉜다). `listConnections.kinds`는 4행이 되고 `preset` 행 label은 `Preset`이다. 앱은 kind 이름으로 행을 찾으므로 기존 화면은 영향이 없다.

## 9. CEO 결정 필요

- codex_app_server 잠금 해제 조건(ADR 0003 §10 (a)/(b)/(c)). 결정 전에는 잠긴 채 출시한다.
- claude_code 게이트 2(T13 실계정 E2E) 실시 여부.
