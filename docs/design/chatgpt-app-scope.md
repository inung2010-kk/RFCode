# C10 앱 쪽 범위 보고 (SWIFT, 읽기 전용 조사)

> 보관본(ATLAS 사본에서 옮김, 내용 변경 없음). §2의 D1~D6은 `chatgpt-plan-gaps.md` §5 "앱 계약"에서 확정했다. 이 문서와 다르면 그 §5가 이긴다.

기준: main c23e0d6. 코드 변경 0, 앱 실행·창·open 명령 0.
표시: [사실] 코드·문서에서 확인 / [추정] 확인 못 함 / [제안] SWIFT 제안(ATLAS·ARCH·FORGE2 결정 필요).
읽은 것: apps/macos/Sources/RFCodeUI/Connection/ChatGPTStatus.swift(전체), RFEngineKit/Connection/ConnectionContract.swift, RFEngineKit/Transport/OutgoingMethod.swift·JSONRPCConnection.swift(일부), engine-rust/src/connection.rs 300~470행, docs/design/chatgpt-plan-gaps.md, docs/adr/0003 §3·§7·§9, docs/adr/0005 §2·§8.

## 0. 결론 요약

- 앱이 지금 아는 ChatGPT 계약은 `_rf/login {kind}`(결과 `{}` 또는 즉시 거절 Status)과 `_rf/connection` 알림, `listConnections`의 `signedIn` 세 가지뿐이다 [사실]. 계정 N개, 취소, openUrl, 계정 관리는 앱에 없다.
- 앱 코드는 C10 엔진 응답 형식이 정해진 뒤 3개 PR(약 220 / 300 / 360줄, 시험 포함)로 한다 [제안].
- 착수 전에 정해야 할 계약 공백 6개가 있다(§2). 특히 openUrl 알림 이름과 params, 취소 메서드 이름, "로그인 끝" 신호.
- Transport(`OutgoingMethod.swift`, `IncomingNotification`)를 고쳐야 하므로 Transport 예외 승인이 필요하다(OutgoingMethod.swift 32행은 지금 수정 금지 대상).

## 1. ChatGPTStatus.swift가 기대하는 것 [사실]

| 위치 | 지금 앱 | 근거 |
| --- | --- | --- |
| 로그인 시작 | `_rf/login {kind:"codex_app_server"}`만 보냄. `localId` 없음(항상 새 계정 취급) | ConnectionContract.swift 81·99행 |
| 로그인 끝 | 앱 자체 상태 `signingIn`. 끝은 ChatGPT kind의 더 새 `_rf/connection` Status가 오면, 또는 `connection_locked`면 | ChatGPTStatus.swift 6~7행, 187~192행 |
| 취소 | 앱 안에서만 `signingIn=false`. 엔진에 아무것도 안 보냄 | 185행 |
| openUrl | 받는 길 없음. URL 검사 함수 `ChatGPTSignInURL.isAllowed`만 있음(접두 `https://auth.openai.com/api/accounts/authorize?` + 파싱한 host 재확인 + fragment 없음) | 129~138행, IncomingNotification에 없음(OutgoingMethod.swift 32행) |
| Reopen·Switch·Use·Manage Usage·Sign Out·Try Again | 전부 비활성(`isEnabled` default false) | 157~165행 |
| 계정 | 계정 개념 없음. `signedIn: Bool` 하나와 활성 Status만. 계정 이름 표시 자리는 "계약에 없음"으로 비워 둠 | 86행, 90행 주석 |
| 오류 코드 | signInFailed(consent_declined, account_mismatch, client_invalid), signInAgain(signin_required, auth_expired), 나머지 cantConnect, usage_limit은 ready(limitReached) | 34~45행, 28~29행 |

## 2. C10 엔진 설계와의 차이(착수 전 확정 필요)

| # | 항목 | 문서 상태 | 앱 영향 | 필요한 결정 |
| --- | --- | --- | --- | --- |
| D1 | 로그인 시작 | ADR 0005 §8: `_rf/login {kind, localId?}`. 그런데 엔진 `CHATGPT_METHODS`(connection.rs 436~441행)에 `_rf/chatgpt/login/start`도 남아 있음 [사실] | 앱은 `_rf/login`만 쓸 예정 | `login/start`를 지울지 별칭인지 FORGE2 확정 |
| D2 | openUrl 알림 이름·params | ADR 0003 §3.2는 `_rfcode/chatgpt/openUrl`. ADR 0005 §8은 계정 관리 이름공간만 `_rf/chatgpt/`로 바꾼다고 적고 openUrl은 언급 없음 [사실] | `IncomingNotification`에 추가해야 받음(Transport) | 이름(`_rf/chatgpt/openUrl` [제안]), params `{url, attemptId?}` 확정. 시도 구분자가 있어야 앞 시도의 늦은 알림을 버릴 수 있음 |
| D3 | 취소 | ADR 0003 §3.3은 `_rfcode/chatgpt/cancelLogin`, §9·ADR 0005 §8은 `_rf/chatgpt/login/cancel` [사실] | 앱은 지금 엔진에 취소를 안 보냄 | `_rf/chatgpt/login/cancel` 확정, 결과(`{}`? 취소 Status?) 확정 |
| D4 | 로그인 끝 신호 | ADR 0003 §9 `login/finished {localId}` → ADR 0005 §8에서 `_rf/connection`으로 바뀜 [사실] | 앱은 kind가 codex인 Status로 끝을 판단 | 활성 연결이 BYOK인 채로 새 ChatGPT 계정을 로그인할 때도 `_rf/connection`이 오는지, 오면 `kind`·`state`가 무엇인지. 안 오면 앱은 끝을 모름 [추정 위험] |
| D5 | 취소·시간 초과·실패의 Status | ADR 0003 §3.3: 엔진 5분 시간 제한, 취소 시 즉시 닫음. 이때 앱에 무엇이 오는지 문서에 없음 | 취소됨/시간 초과를 화면에서 구분하려면 코드가 필요 | `chatgpt_login_cancelled`, `chatgpt_login_timeout`(가칭) 같은 코드를 둘지 결정 [제안] |
| D6 | 계정 N개 | ADR 0003 §9 `accounts/list` → `{accounts:[{localId,label,email,planEnabled,active}]}`, setActive·rename·signOut→`{remoteRevoked}`. 1.0 계정 수는 CEO 결정 대기(gaps §4-4) [사실] | 지금 화면은 계정 0/1 가정. Status에 계정 이름(`account`, ADR 0005 §2.3)이 있으나 앱 `ConnectionStatus`는 디코드 안 함 | N개 일반으로 그리고 상한은 엔진 응답 그대로 [제안]. `email` 표시 여부는 PIXEL·NOVA |

그 밖에 앱이 아직 다루지 않는 ADR 0003 §7 코드(전부 지금은 "Can’t Connect"로 떨어짐): `chatgpt_plan_disabled`, `chatgpt_not_eligible`(재시도·재로그인 반복 금지), `chatgpt_unavailable`, `chatgpt_unsupported`, `chatgpt_storage_failed`, `codex_unavailable`, `codex_version_unsupported`, `tools_not_isolated`.

## 3. openUrl을 받았을 때 앱이 할 일 [제안]

1. 받는 조건: 이 앱이 시작한 로그인 시도가 대기 중일 때만(`signingIn`이고, D2에 시도 구분자가 생기면 그 값이 같을 때만). 대기 중이 아니면 버린다(엔진이 아무 때나 브라우저를 열게 하지 않음). 시도당 처음 한 번만 자동으로 연다.
2. URL 검증: 기존 `ChatGPTSignInURL.isAllowed` + 추가 조건
   - 길이 상한(예 8 KiB), 제어 문자·공백 0
   - 파싱 결과 scheme `https`, host 정확히 `auth.openai.com`, port 없음, user·password 없음, path 정확히 `/api/accounts/authorize`, fragment 없음
   - 실패하면 열지 않고 `cantConnect`로 끝내며 엔진에 `login/cancel`을 보낸다. URL은 오류·로그 어디에도 남기지 않는다.
3. 열기: `NSWorkspace.shared.open(url)`(시스템 기본 브라우저). 뷰 모델에는 `URLOpener` 프로토콜로 주입해서 시험은 가짜 opener만 쓴다(시험에서 실제 브라우저 0회). `open(1)`·Process 호출 없음. 실패(false)면 "Reopen Browser" 단추를 기본 동작으로.
4. Reopen Browser: 같은 시도의 검증된 URL을 메모리에만 들고 있다가 다시 연다. 시도가 끝나면(성공·실패·취소·시간 초과) 즉시 버린다. 디스크·UserDefaults·로그 0.
5. 취소: Cancel 단추 → `_rf/chatgpt/login/cancel` 전송 → 앱 상태는 바로 notConnected(또는 이전 상태)로 돌리고, 그 뒤 도착한 openUrl·같은 시도의 Status는 버린다. 엔진 응답 실패여도 앱은 대기를 끝낸다.
6. 시간 초과: 엔진이 5분에 닫는다(ADR 0003 §3.3). 앱은 엔진 신호가 안 올 때를 대비해 5분 + 15초 뒤 스스로 대기를 끝내고 `login/cancel`을 보낸다. 시계는 주입(시험은 가짜 시계).
7. 엔진 연결이 끊기면(엔진 재시작) 대기 종료, 보관 URL 폐기.

## 4. 토큰이 앱에 오지 않게 지키는 방법 [제안]

현재 [사실]: 앱 계약 타입(`ConnectionStatus`, `ConnectionKindInfo`)에 토큰 필드가 없고, RFEngineKit에 Logger 0건, UI의 Logger 3개(Lifecycle·Windowing·Settings)는 연결 값을 찍지 않는다. 다만 `ConnectionError.remote(code:message:)`가 엔진 오류 문장을 그대로 들고 있다(JSONRPCConnection.swift 6행) — 화면은 코드만 쓰지만 문장이 남을 자리가 있다.

1. 계약 타입에 토큰·code·verifier 필드를 만들지 않는다. 새 디코드 타입(계정, openUrl)은 필요한 필드만 명시 디코드.
2. openUrl URL은 비밀 취급(state·code_challenge 포함, ADR 0003 §3.2): `Text`·접근성 라벨·로그·오류에 0. `CustomStringConvertible`/`Debug` 출력은 가린 래퍼로 든다(`Redacted` 재사용 또는 `SignInURL` 래퍼).
3. ChatGPT 경로 오류는 code만 쓴다. `ConnectionError.remote`의 message를 ChatGPT 화면·로그에 쓰지 않는다는 것을 소스 단언으로 고정.
4. 계정 `email`은 개인정보라 화면 표시만, 로그 0.
5. 시험(합성값, gaps §3.0 방식): 가짜 엔진이 응답·알림·오류 message 안에 `rfct_` 합성 토큰과 합성 `code`/verifier를 끼워 보내도
   - 앱 상태 값(`ChatGPTState`, Display의 모든 문자열, 계정 모델)의 `String(describing:)`에 0건
   - 앱이 엔진에 보낸 요청 본문에 0건
   - 거절된 openUrl 뒤 오류에 URL 0건
   - 소스 검사: ChatGPT 관련 파일에 `Logger`/`print`/`NSLog`로 url·message를 넘기는 곳 0
6. 앱은 키체인·`accounts.json`을 읽지 않는다(엔진만). 소스에 `SecItem`·`accounts.json` 0건을 단언.

## 5. 필요한 화면 상태 목록(문구는 PIXEL 몫, 목록만)

이미 있는 것: 불러오는 중, 잠김(이 버전에서 사용 불가), 연결 안 됨, 로그인 중(브라우저 대기: Reopen/Cancel), 사용 중, 사용량 한도 도달, 로그인됨-사용 안 함, 오류 3종(Sign-In Failed / Sign In Again / Can’t Connect).

새로 필요한 것:
1. 브라우저를 열지 못함(NSWorkspace 실패) — 로그인 중 안에서 Reopen을 기본 단추로
2. 받은 로그인 주소가 올바르지 않음(검증 실패) — 별도 문구 또는 Can’t Connect로 합칠지
3. 취소됨 — 상태를 따로 둘지, 조용히 이전 상태로 돌아갈지
4. 시간 초과(5분)
5. 요금제에서 사용 불가 `chatgpt_plan_disabled` / 자격 없음 `chatgpt_not_eligible`(Try Again 없이)
6. 일시적으로 사용 불가 `chatgpt_unavailable`(토큰 유지, 자동 재시도 중)
7. 지원하지 않는 기능 `chatgpt_unsupported`
8. 저장 실패 `chatgpt_storage_failed`
9. Codex 실행 파일 없음/버전 미지원 `codex_unavailable`, `codex_version_unsupported`
10. 도구 격리 불가 `tools_not_isolated`(ADR 0002 공유 문구 재사용 여부)
11. 계정 목록(N개): 계정별 줄(이름, 메일 표시 여부, 요금제 사용 가능 여부, 활성 표시), 계정 추가, 이름 바꾸기, 활성으로 전환
12. 로그아웃 확인 대화 + 원격 해제 미확인 안내(`remoteRevoked=false`, ADR 0003 §9 문장)
13. 사용 중 상태의 계정 이름 표시("ChatGPT Plan · <label>", SPEC §3 3행 자리)
14. Manage Usage 링크(`https://chatgpt.com/settings/usage`, 고정 URL)

## 6. PR 분할과 줄 수 예상 [제안, 각 400줄 이하·시험 포함]

| PR | 내용 | 파일 | 예상 줄 | 선행 조건 |
| --- | --- | --- | --- | --- |
| A1 계약·Transport | `OutgoingMethod`에 `_rf/chatgpt/login/cancel`·`accounts/list`·`setActive`·`rename`·`signOut` 추가, `IncomingNotification`에 openUrl 추가, `ConnectionClient`에 같은 메서드, 계정·openUrl 디코드 타입(필요 필드만), `ConnectionStatus.account` 디코드 | OutgoingMethod.swift, ConnectionContract.swift, 새 ChatGPTContract.swift, 시험 | 약 220 (코드 110 + 시험 110) | D1~D6 확정, Transport 예외 승인 |
| A2 로그인 흐름 | openUrl 수신 조건·검증 강화·`URLOpener`(NSWorkspace) 주입, Reopen, Cancel→엔진 전송, 앱 쪽 시간 초과(가짜 시계), 끊김 처리, 새 오류 코드 매핑, 비누출 시험 | ChatGPTStatus.swift 분리(ChatGPTSignIn.swift), ConnectionSettingsView 연결, 시험 | 약 300 (코드 150 + 시험 150) | A1 병합, §5 1~10 문구(PIXEL) |
| A3 계정 N개 | 계정 목록 모델·화면, 추가·전환·이름 바꾸기, 로그아웃 확인과 remoteRevoked 안내, 사용 중 계정 이름, Manage Usage 링크 | 새 ChatGPTAccountsView.swift·모델, 시험 | 약 360 (넘으면 A3a 목록·전환 / A3b 이름·로그아웃) | A2 병합, §5 11~14 문구, 1.0 계정 수 CEO 결정(1개로 제한되면 A3는 계정 1개 화면으로 줄어 약 200) |

시험은 모두 `swift test`(창 없음): 가짜 엔진 + 가짜 opener + 가짜 시계. 실계정·실브라우저 0. 상태별 문구 키·단추 활성·색 토큰을 시험으로 고정(실화면 캡처 대체 규칙).

## 7. 확인하지 못한 것

- C10 엔진 PR(FORGE2)의 실제 응답 형식 — 아직 없음. 이 보고의 §2는 문서 기준.
- 활성 연결이 BYOK일 때 ChatGPT 로그인 끝에 `_rf/connection`이 오는지(D4).
- 릴리스 빌드에서 codex가 잠겨 있으면(`release_gate`) 이 화면 전체가 잠김 상태로만 보인다 — 시험은 개발 빌드 가짜 엔진으로만 가능.
- `NSWorkspace.open`의 실제 동작(브라우저가 앞으로 오는 것)은 창 금지 규칙상 확인하지 않음. 대표님 계실 때 실화면 확인 대상.
