# ADR 0003: 선택형 공급자 "ChatGPT 요금제(Codex)" — Sign in with ChatGPT + Codex app-server

- 상태: 제안(ARCH, 2026-11-30). GUARD 검토 전. 작업지시서 RF-CODE-CODEX-OAUTH-WO의 ARCH 항목.
- 기준: main `e000db7`. ADR 0001(Rust 엔진, env 허용 목록, 프로세스 그룹, 키체인 §5, 오류 원문 비누출)을 따른다. 동봉·VerifyBundle 규칙은 이 문서 §8에 자체로 둔다(ADR 0002는 개정 3으로 동봉이 없어져 참조하지 않음).
- 범위: OAuth·토큰 수명주기(엔진), app-server 구동·변환(엔진), 승인 연결, 앱↔엔진 계약 추가, 동봉. UI 문구·목업은 PIXEL, 화면 연결은 SWIFT.
- 근거(공식, 2026-11-30 원문 `.md` 확인):
  - https://developers.openai.com/siwc/token-sharing-open-source (개요·대상)
  - …/sign-in, …/profiles-and-sessions, …/token-reference, …/errors-and-recovery, …/preview-limitations, …/codex-app-server
  - https://developers.openai.com/siwc/ui-ux-guidelines
  - https://developers.openai.com/codex/app-server , https://developers.openai.com/codex/config-reference
- 시험 원칙: 실제 ChatGPT 계정·실토큰 사용 금지. 모의 인가 서버·모의 app-server 픽스처만. 아래 "실측"은 공개 릴리스 파일을 이 Mac에서 `--help`·`codesign`으로만 본 것이고 네트워크 추론·로그인은 없다.

## 1. 결정 요약

1. 공급자 `chatgpt_plan`을 BYOK·Claude Code 공급자와 나란히 둔다. 선택형이고 기본값이 아니다.
2. OAuth와 토큰은 엔진(Rust `auth/chatgpt`)만 다룬다. 앱(Swift)은 토큰을 보지 않는다. 앱은 브라우저 열기와 계정 목록 표시만 한다.
3. 추론은 엔진이 `codex-app-server --listen stdio://`를 자식 프로세스로 띄우고 JSON-RPC(NDJSON)로 구동한다. 액세스 토큰은 `ACCESS_TOKEN` 환경변수로만 넘긴다.
4. 도구 실행은 RF Code가 한다. Codex 내장 셸·패치·웹·MCP·하위 에이전트는 끄고, RF Code 도구를 `dynamicTools`로 준다(§6). 모든 실행은 기존 승인 UI·shell-guard 경로를 지난다.
5. 동봉은 OpenAI 공식 릴리스의 단독 `codex-app-server` 실행 파일(Apache-2.0, OpenAI Developer ID 서명)을 버전 고정으로 `Contents/Helpers/`에 넣는다(§8).
6. 대상 조건 때문에 공개 출시 전 CEO 결정이 필요하다(§10). 개발·모의 시험은 결정 전에도 진행한다.

### 1.1 버린 대안

- 엔진이 Responses API를 직접 부르기(app-server 없이): 크기는 가장 작지만 Codex의 도구 호출 형식·Preview 제약 대응을 우리가 따라가야 한다. WO 기본안(app-server)을 따른다. app-server 동봉 크기가 문제가 되면 재검토 후보.
- 전체 `codex` CLI 동봉(`codex app-server` 하위 명령): 단독 app-server보다 68 MB 크다(§8.1). 같은 옵션(`--listen`, `-c`)을 단독 파일이 지원함을 `--help`로 확인했다.
- 공식 문서 예시의 토큰 파일을 app-server가 읽는 방식: 토큰을 디스크에 평문으로 둔다. 키체인 + env 전달로 대체.

## 2. 구조

[정정: 앱↔엔진 이름공간은 `_rfcode/chatgpt/*`가 아니라 `_rf/chatgpt/*`다. 이름·params는 `docs/design/chatgpt-plan-gaps.md` §5가 우선한다]

```
SwiftUI 앱 ──stdio JSON-RPC(ACP + _rf/chatgpt/*)── rf-engine (Rust)
                                                          ├─ auth/chatgpt: PKCE·루프백·등록·ID 토큰 검증·갱신·폐기·키체인
                                                          └─ provider/codex_app_server ──stdio NDJSON── codex-app-server (Helpers, OpenAI 서명)
                                                                                                         └─ HTTPS → api.openai.com/v1 (Responses)
```

- 엔진만 `auth.openai.com`에 접속한다(인가 코드 교환·갱신·폐기·JWKS). app-server는 `api.openai.com/v1`에만 접속한다.
- 세션·ACP·권한·오류 정규화는 지금처럼 엔진이 한다. app-server 이벤트는 허용 목록 변환만 거쳐 Delta가 된다(§5.3).

## 3. OAuth 흐름 (엔진 `auth/chatgpt`)

### 3.1 호스트 ID와 등록

- `ext_agent_host_id`: 설치(사용자 계정·Mac)당 1회 `urn:uuid:<v4>`로 만든다. 비밀이 아니다. 엔진 데이터 폴더의 메타데이터 파일(§4.2)에 둔다. 재설치·데이터 삭제 시 새로 만든다(그러면 계정별 새 등록이 생긴다. 허용).
- `agent_name_hint`와 `initialize.clientInfo.name`: `"RF Code"` 고정(WO 6, CEO 확인 대기). 최초 등록 요청에만 넣는다. 재인가에서는 빼야 한다(공식).
- 새 계정: `client_id=dynamic_agent_client`. 콜백에서 받은 발급 `client_id`(`oaiapp_…`)를 계정 레코드에 저장한다. 콜백에 발급 ID가 없으면 등록 미완료로 보고 아무것도 저장하지 않는다. `dynamic_agent_client`를 발급 ID로 저장하는 코드는 시험으로 막는다(T3).
- 기존 계정 재인가: 그 계정의 발급 `client_id` + 같은 host ID + `login_hint`(저장된 이메일).

### 3.2 인가 요청

- 매 시도마다 새 `state`(32바이트 CSPRNG), `nonce`(32바이트), PKCE verifier(43~128자) + `S256` challenge.
- `scope=openid profile email offline_access resource.invoke chatgpt.tokens.use.direct`, `resource=https://api.openai.com/v1`.
- `id_token_hint`는 보내지 않는다(결정). 공식 문서상 선택 항목이고, 보내면 인가 URL이 토큰을 담게 되어 URL 전달 경로(엔진→앱→브라우저) 전체를 비밀 취급해야 한다. 대가: 재인가 때 계정 선택 화면이 한 번 더 뜬다. `login_hint`로 완화한다.
- 결과적으로 인가 URL에는 토큰이 없다. 그래도 `state`·`code_challenge`가 있으므로 엔진·앱 모두 URL을 로그에 쓰지 않는다.
- 브라우저 열기: 엔진이 `_rf/chatgpt/openUrl {attemptId, url}` 알림으로 URL을 앱에 주고, 앱이 `NSWorkspace.shared.open`으로 시스템 브라우저를 연다. 엔진이 `/usr/bin/open`을 부르지 않는다(argv 노출, Windows 재사용성). 앱은 URL이 `https://auth.openai.com/api/accounts/authorize?`로 시작할 때만 연다.

### 3.3 루프백 콜백

- 브라우저를 열기 전에 `127.0.0.1`에 바인딩한다. 포트는 1455를 먼저 시도하고 쓰이고 있으면 OS가 고른 빈 포트(공식: 이후 로그인은 다른 포트 가능). `redirect_uri=http://127.0.0.1:<port>/auth/callback`. `localhost`·`0.0.0.0`·IPv6는 쓰지 않는다.
- 받아들이는 요청: `GET /auth/callback` 하나. 그 외 경로·메서드는 404 후 계속 대기. 요청 줄·헤더 상한 8 KiB.
- `state`를 상수 시간 비교로 확인한다. 다르면 400, 시도 유지(다른 탭 공격 대비). 맞으면 리스너를 즉시 닫는다(한 번만).
- `error=access_denied`: `state` 확인 뒤 시도 종료, 코드 교환 안 함 → `chatgpt_consent_declined`.
- 시간 제한 5분, 사용자 취소(`_rf/chatgpt/login/cancel {attemptId}`) 시 즉시 닫는다. 끝은 `_rf/chatgpt/login/ended`로 알린다(design gaps §5.3).
- 응답 HTML은 고정 문구("RF Code로 돌아가세요")만. 쿼리 값을 되비추지 않는다.

### 3.4 코드 교환과 검증

- `POST https://auth.openai.com/api/accounts/oauth/token`(form): `grant_type=authorization_code`, 발급 `client_id`, `code`, `code_verifier`, 같은 `redirect_uri`, 같은 `resource`. 비밀 없음.
- `invalid_grant`: 코드 폐기, 발급 ID는 유지하고 새 시도를 안내한다.
- ID 토큰 검증(전부 통과해야 저장): `/.well-known/openid-configuration`의 `jwks_uri` 서명(알고리즘은 헤더의 `alg`가 아니라 허용 목록 `RS256`만 [확인 필요, T4]), `iss == https://auth.openai.com`, `aud`에 발급 `client_id` 포함, `exp` 미래(시계 오차 60초), `nonce` 일치. 계정 식별은 검증된 `sub`만 쓴다(이메일은 표시용).
- 재인가: 새 `sub`가 선택한 계정 레코드의 `sub`와 다르면 저장하지 않고 `chatgpt_account_mismatch`. 다른 계정 레코드를 덮어쓰지 않는다(공식 "Never overwrite another account registration's credentials").
- 권한: 토큰 응답 `scope`에 `chatgpt.tokens.use.direct`가 없으면 로그인은 유지하되 `plan_enabled=false`로 저장하고 추론하지 않는다(`chatgpt_plan_disabled`). 사용자가 설정에서 다시 켜면 전체 scope로 재인가.
- JWKS는 메모리에 최대 1시간 캐시. 모르는 `kid`면 1회 다시 받는다.

## 4. 저장

### 4.1 비밀(키체인, ADR 0001 §5와 같은 방식)

- 항목: generic password. 서비스 `roadfinancial.co.kr.rfcode.chatgpt`, 계정 `<local_id>`(우리가 만든 UUID. 이메일·sub를 이름에 쓰지 않음).
- 값: JSON `{refresh_token, id_token, access_token, access_exp}`. 액세스 토큰도 저장한다(1시간 유효, 앱 재시작 직후 갱신 왕복을 줄임). 값 타입은 `zeroize` + `<redacted>` 출력 타입.
- 계정마다 항목 하나. 한 항목의 값을 다른 계정의 발급 `client_id`와 함께 쓰는 경로가 없도록, 레코드 타입이 `(local_id, client_id, tokens)`를 한 덩어리로만 노출한다(GUARD HIGH: 계정 간 혼용).
- ad-hoc 서명 엔진은 업데이트마다 키체인 접근 확인 창이 뜰 수 있다(ADR 0001 §5 개발 메모와 같은 위험). 출시 빌드의 서명 정책은 BUILD와 정한다. 대안(공식 허용): 0600 파일 원자적 쓰기. 1차는 키체인.

### 4.2 메타데이터(파일, 비밀 아님)

- 위치: 엔진 데이터 폴더 `chatgpt/accounts.json`, 0600, 임시 파일 + `rename` 원자적 쓰기.
- 내용: `host_id`, 계정 배열 `{local_id, label, email, sub, client_id, plan_enabled, signed_in, created_at}`, `active_local_id`.
- `signed_in`: 로그인 저장(키체인 쓰기 성공) 때 true, `signOut`의 로컬 토큰 삭제나 재로그인이 필요해 토큰을 버릴 때 false. 같은 계정 잠금(§5.4) 안에서 쓴다. 앱의 `listConnections` `signedIn`(ADR 0005 §2.3)은 이 값만 본다.
- 앱에는 `local_id`·`label`·`email`·`plan_enabled`·활성 여부만 보낸다. `sub`·`client_id`는 엔진 밖으로 내보내지 않는다(불필요).

### 4.3 계정별 Codex 홈

- app-server의 `CODEX_HOME`을 계정별 폴더 `chatgpt/codex-home/<local_id>/`(0700)로 준다. 사용자 `~/.codex`의 설정·스킬·MCP·기록이 섞이지 않고, 계정 간 스레드도 섞이지 않는다.
- 이 폴더에는 토큰을 두지 않는다(env로만 전달). `history.persistence="none"`으로 `history.jsonl`을 끈다. 스레드 rollout은 `thread/resume`에 필요하므로 남는다(로컬 대화 내용, 계정 로그아웃 시 폴더 삭제).

## 5. 추론 (엔진 `provider/codex_app_server`)

### 5.1 실행

- 경로: `Contents/Helpers/codex-app-server`만(spawn 전 검사: 일반 파일, 링크 아님, 그룹·기타 쓰기 없음, 해시가 §8.2 고정값과 같음). PATH·사용자 설치 codex는 쓰지 않는다.
- argv(토큰 없음): `--listen stdio://` 와 `-c` 고정 목록:
  - 공식 provider: `model_provider="openai_chatgpt_plan"`, `…name="ChatGPT plan"`, `…base_url="https://api.openai.com/v1"`, `…env_key="ACCESS_TOKEN"`, `…wire_api="responses"`, `…requires_openai_auth=false`, `…supports_websockets=false`
  - 격리(§6): `features.shell_tool=false`, `features.unified_exec=false`, 패치 도구 끄기(config-reference에 키 없음, 이름 [확인 필요, T7]), `web_search="disabled"`, `features.multi_agent=false`, `mcp_servers={}`, `approval_policy="on-request"`, `sandbox_mode="read-only"`, `shell_environment_policy.inherit="none"`, `history.persistence="none"`([확인 필요, T7] config-reference에서 못 찾음)
- env: `env_clear()` 후 ADR 0001 허용 목록 + `CODEX_HOME` + `ACCESS_TOKEN`. 로그 env(`RUST_LOG`, `RUST_BACKTRACE`, `CODEX_*` 중 `CODEX_HOME` 외)는 허용 목록에서 뺀다(자식이 토큰을 로그에 남길 여지 축소). 다른 계정 토큰·Anthropic 키·`OPENAI_API_KEY`는 넣지 않는다.
- 프로세스 그룹, stdin/stdout pipe, stderr는 읽어서 버린다(길이만 진단). 종료: `shutdown` 요청 → 2초 → SIGTERM → 2초 → SIGKILL(ADR 0001 E9와 같은 계단).
- 같은 Mac의 같은 사용자 프로세스는 자식 env를 읽을 수 있다(`ps eww`). 키체인도 같은 사용자 위협 모델이므로 수용한다. 다른 사용자는 읽지 못한다.

### 5.2 핸드셰이크와 스레드

- `initialize { clientInfo: {name:"RF Code", title:"RF Code", version}, capabilities: {experimentalApi:true} }` → 성공 후 `initialized`. `experimentalApi`는 `dynamicTools` 때문에 필요하다(§6). 
- `thread/start { model, cwd, dynamicTools, ephemeral:false }` → `thread.id`를 RF Code 세션에 기록한다. `turn/start`로 입력, `turn/interrupt`로 취소(ACP cancel 연결).
- `model/list`는 카탈로그일 뿐 권한 확인이 아니다(공식). 모델 선택지는 보여 주되 실패는 §7 코드로 처리한다.

### 5.3 이벤트 → Delta

- 허용 목록: `item/agentMessage/delta`(텍스트), `item/reasoning/*`(접힘 표시, 원문 그대로 앱에 보낼지는 BYOK와 같은 정책), `item/started|completed`의 `dynamicToolCall`(도구 카드), `turn/completed`(finish reason: `completed`→`stop`, `interrupted`→`cancelled`, `failed`→§7), `error`(§7, `willRetry=true`면 무시하고 대기).
- 그 밖의 알림은 버린다. 서버 요청 중 §6.2 목록에 없는 것은 거절 응답한다.

### 5.4 토큰 갱신과 재시작 (직렬화)

- 갱신 시점: `turn/start` 직전에 `access_exp - now < 10분`이면 갱신. 응답의 `earliest_refresh_at` 이전에는 갱신하지 않는다(그 사이 만료가 오면 [확인 필요, T9]). 턴 중에는 갱신하지 않는다(액세스 토큰 1시간, 10분 여유).
- 직렬화(GUARD HIGH: 갱신 경합): 계정마다 (1) 엔진 안 `tokio::sync::Mutex` 와 (2) 프로세스 간 파일 잠금 `chatgpt/locks/<local_id>.lock`(`flock` 배타, 대기 10초). 순서: 잠금 획득 → 키체인 다시 읽기 → 이미 다른 쪽이 갱신해 `access_exp`가 충분하면 그 값을 쓰고 끝 → 아니면 `grant_type=refresh_token`(발급 `client_id`, `resource`) → 새 토큰을 키체인에 먼저 쓰고 → 잠금 해제 → 사용. 세부 규칙은 아래 회전 확정 규칙.
- 회전 확정 규칙(GUARD HIGH-1): 잠금 안에서 refresh 요청 **전에** `accounts.json`의 그 계정에 `refresh_state="in_flight"`를 원자적으로 쓴다. 이 표시 쓰기가 실패하면 요청하지 않는다(`chatgpt_storage_failed`, 옛 토큰 유지).
  - 응답 → 키체인 쓰기 성공 → `refresh_state` 삭제 → 잠금 해제. 이때만 회전이 확정된다.
  - 키체인 쓰기 실패: `refresh_state="pending"`으로 바꾼다. 이 프로세스는 새 토큰으로 진행 중 세션만 이어 가고, 턴 경계마다 잠금 안에서 키체인 쓰기를 다시 시도한다(성공 시 표시 삭제). 앱에 `chatgpt_storage_failed`.
  - 다른 프로세스·다음 실행이 잠금을 잡았을 때 `in_flight`나 `pending`이 보이면 키체인의 옛 refresh 토큰을 **쓰지 않는다**. 표시를 남긴 프로세스가 살아 있으면(`pending`, 소유 pid·시작 시각 일치) 그 계정은 `chatgpt_storage_failed`로 멈추고, 아니면(`in_flight`는 잠금이 풀렸으니 소유자가 응답 처리 전에 죽은 것) 그 계정 토큰을 삭제하고 `chatgpt_signin_required`. 옛 토큰 재사용 → `refresh_token_reused` → 계정 삭제 경로가 생기지 않는다.
  - pending 프로세스가 끝날 때까지 키체인 쓰기에 실패하면 종료 시 표시를 `in_flight`와 같은 처리 대상으로 남긴다(다음 실행 재로그인). 새 토큰을 0600 파일 등 다른 곳에 임시 저장하지 않는다.
- 같은 잠금 안에서만 하는 쓰기: 갱신 저장, 재인가(로그인) 저장, `signOut`(§9). 갱신은 키체인에 쓰기 직전에 그 계정 레코드가 아직 있는지(로그아웃되지 않았는지) 다시 확인하고, 없으면 새 토큰을 버리고 폐기만 시도한다(토큰 부활 방지).
- 갱신 오류: `invalid_grant`·`invalid_refresh_token`·`token_expired`·`refresh_token_expired`·`refresh_token_invalidated`·`refresh_token_reused` → 그 계정 토큰 삭제, `chatgpt_signin_required`. `invalid_client` → `chatgpt_client_invalid`(재등록 안내). 네트워크·5xx → 최대 3회 지수 백오프, 실패 시 `chatgpt_unavailable`(토큰 유지).
- 재시작: 갱신 뒤 다음 턴 전에 app-server를 §5.1 순서로 끄고 새 `ACCESS_TOKEN`으로 다시 띄운 뒤 `initialize` → `thread/resume { threadId }`(같은 `CODEX_HOME`이라 기록이 이어진다, 공식 "Local thread history and thread/resume still work with store:false"). 턴 사이에만 하므로 대기 중 승인 요청은 없다.
- 턴 중 `unauthorized`(만료·폐기): 턴을 `chatgpt_auth_expired`로 끝내고 위 갱신·재시작을 한다. 사용자 입력을 자동 재전송하지 않는다(도구 부작용 중복 방지).

## 6. 도구와 승인 (GUARD HIGH: 승인 우회)

### 6.1 원칙

- RF Code 밖에서 실행되는 도구가 없어야 한다. Codex의 승인 요청만 믿고 내장 셸을 켜 두면, `on-request` 정책에서 샌드박스 안 명령은 묻지 않고 실행된다(공식 approval 설명). 그래서 내장 실행 도구를 끄고 RF Code 도구를 `dynamicTools`로 준다. BYOK 공급자와 같은 도구 실행 경로(RF Code 도구 + 승인 UI + shell-guard)다.
- `dynamicTools`(`thread/start`, 실험 API): 도구 정의는 기존 RF Code 도구 스키마에서 만든다. 이름은 Codex 예약 이름공간을 피해 `rfcode` 이름공간에 둔다. 호출은 `item/tool/call` 서버 요청으로 오고, 엔진은 이를 기존 도구 실행기(승인 UI → shell-guard → 실행)로 보낸 뒤 결과를 응답한다. 승인 거절은 `success:false`와 고정 문구로 돌려준다.
- 이중 장치: 혹시 내장 실행이 남아 `item/commandExecution/requestApproval`·`item/fileChange/requestApproval`·`item/permissions/requestApproval`이 오면 항상 `decline`(권한은 빈 부분집합)으로 답하고 `tools_not_isolated` 진단을 1회 남긴다. 사용자에게 승인 창을 띄워 Codex 내장 실행을 허용하는 경로는 만들지 않는다. `acceptForSession`·`acceptWithExecpolicyAmendment`는 어떤 경우에도 보내지 않는다.
- 항목 검사(허용 목록, fail-closed): `thread/start` 응답과 **모든** `item/started`·`item/completed`의 `type`이 아래 허용 목록 밖이면 턴을 중단하고 `tools_not_isolated`. 금지 목록은 쓰지 않는다(버전을 올리며 생긴 새 항목도 막기 위해). 이름은 고정 버전 v0.172.0 소스(`codex-rs/app-server-protocol/src/protocol/v2/item.rs`의 `ThreadItemPayload`, `#[serde(tag = "type", rename_all = "camelCase")]`) 기준이다. 공개 문서 페이지의 `collabToolCall`은 실제 값 `collabAgentToolCall`과 다르므로 문서가 아니라 고정 소스를 따른다(GUARD3 #44 M2).
  - 허용: `userMessage`, `agentMessage`, `reasoning`, `plan`, `contextCompaction`, `hookPrompt`, 그리고 `namespace`가 `rfcode`인 `dynamicToolCall`.
  - 그 밖은 모두 거절. 참고로 v0.172.0에서 거절되는 항목: `commandExecution`, `fileChange`, `mcpToolCall`, `webSearch`, `collabAgentToolCall`, `subAgentActivity`, `imageView`(로컬 파일 읽기), `imageGeneration`, `sleep`, `enteredReviewMode`, `exitedReviewMode`, `functionCallOutput`, `rfcode` 외 이름공간의 `dynamicToolCall`.
  - `functionCallOutput`이 `rfcode` 도구 결과를 나르는 데 쓰이는지 [확인 필요, T6·T12]. 쓰인다면 `namespace == "rfcode"`인 경우만 허용 목록에 더한다(ADR 수정 PR로).
  - 허용 목록은 엔진 상수 하나에 두고, codex 버전을 올릴 때(§8.2) 새 버전의 `ThreadItemPayload`와 대조한다.
  - 모의 app-server로 시험(T6), 실제 동작은 실계정 E2E에서만 닫힌다.

### 6.2 받아들이는 서버 요청

| 요청 | 처리 |
|---|---|
| `item/tool/call` (`rfcode` 이름공간) | RF Code 승인·shell-guard 경로 |
| `item/tool/call` (그 외 이름) | 실패 응답 |
| `item/commandExecution/requestApproval`, `item/fileChange/requestApproval` | `decline` + 진단 |
| `item/permissions/requestApproval` | 빈 권한 + 진단 |
| `item/tool/requestUserInput`, MCP elicitation | `cancel`(MCP 끔이라 오지 않아야 함) |
| 그 밖 | JSON-RPC `-32601` |

## 7. 오류와 비누출 (GUARD HIGH: 토큰 노출)

- 앱으로 가는 추가 코드(계약 추가, SWIFT 영향): `chatgpt_signin_required`, `chatgpt_consent_declined`, `chatgpt_plan_disabled`, `chatgpt_account_mismatch`, `chatgpt_not_eligible`(403 `subscription_sharing_user_not_eligible`, 재시도·재로그인 반복 금지), `chatgpt_usage_limit`(429, 사용량 링크 표시), `chatgpt_unavailable`(503 계열, 토큰 유지·백오프), `chatgpt_unsupported`(400 `…unsupported_capability`), `chatgpt_auth_expired`, `chatgpt_client_invalid`, `chatgpt_storage_failed`, `codex_unavailable`(실행 파일 없음·시작 실패), `codex_version_unsupported`, `tools_not_isolated`(ADR 0002와 공유).
- 매핑 근거는 app-server `error.codexErrorInfo`(`usageLimitExceeded`, `unauthorized` 등)와 Responses `error.code`(공식 표). 메시지 문장·`additionalDetails`·HTTP 본문은 앱에 보내지 않는다. 공식이 보존하라는 요청 ID는 엔진 진단 파일에만 남긴다(토큰 아님).
- 금지 위치: 로그·진단·오류 문장·URL·argv·크래시 보고·앱 계약. 엔진의 HTTP 클라이언트 로깅은 끈다(`reqwest` 등 디버그 로그에 form 본문이 찍히지 않게). 시험: 모의 서버가 돌려준 토큰 모양 문자열(`rfct_` 접두 합성값)이 엔진 stdout·stderr·진단 파일·app-server argv에 0건(T10).
- 사용량: 앱 설정의 계정 줄과 `chatgpt_usage_limit` 안내에 `https://chatgpt.com/settings/usage` 링크(공식). 사용량 수치는 받지 않는다.

## 8. 동봉

### 8.1 실측 (ARCH, 2026-11-30, 공개 릴리스 `rust-v0.172.0`, 이 Mac, 실행은 `--help`만)

| 항목 | 값 |
|---|---|
| 단독 `codex-app-server` arm64 | 236,747,952 바이트(tar.gz 93,008,662), Mach-O arm64 |
| 전체 `codex` arm64 | 304,630,320 바이트(tar.gz 120,160,776) |
| x64 단독 | 릴리스에 `codex-app-server-package-x86_64-apple-darwin.tar.gz` 156,092,367만 확인, 단독 파일 크기는 FORGE2 실측 |
| 서명 | "Developer ID Application: OpenAI OpCo, LLC", TeamIdentifier `2DC432GLL2`, hardened runtime, `codesign --verify --strict` 통과 |
| entitlements | `cs.allow-jit`, `cs.allow-unsigned-executable-memory` |
| 옵션 | `--listen stdio://`(기본값), `-c key=value` 지원(`--help`) |

### 8.2 규칙

- 다시 서명하지 않고 OpenAI 서명을 그대로 두며, 바깥 앱 서명이 봉인한다. VerifyBundle의 Helpers 목록(`rf-engine` + 이것)에 고정: `codex-app-server` | Team ID `2DC432GLL2`, hardened runtime | 위 두 entitlements 정확히.
- 받는 방법: 빌드 스크립트가 GitHub 릴리스에서 고정 태그·파일 이름으로 받고 저장소에 고정한 SHA-256으로 검증한다. 저장소에 실행 파일을 커밋하지 않는다.
- 라이선스: Apache-2.0. THIRD_PARTY_NOTICES에 LICENSE·NOTICE 전문, 버전·태그. 수정하지 않으므로 변경 고지 의무는 없다 [변호사 확인 권고].
- 버전 올림: 태그·해시 변경 PR 1개. 버전 기록은 새 파일 `engine-rust/helpers.lock.json`(`codex-app-server`: 태그·파일 이름·SHA-256, 아키텍처별)에 둔다.
- 크기: 현재 앱 대비 arm64 약 237 MB(압축 약 90 MB) 추가, Claude 쪽 동봉은 없음(ADR 0002 개정 3) [추정, DMG 실측은 FORGE2]. 가장 큰 절감은 아키텍처별 DMG(universal이면 x64분이 더해짐). 동봉 없이 사용자 설치 codex를 구동하는 안은 §1.1(CEO 결정 §14-3).

## 9. 앱↔엔진 계약 추가 (SWIFT·PIXEL 영향)

- ACP 확장 메서드(엔진 쪽 이름공간 `_rfcode/chatgpt/`): [정정: 이름·params는 `docs/design/chatgpt-plan-gaps.md` §5가 우선한다]
  - `accounts/list` → `{accounts:[{localId,label,email,planEnabled,active}]}`
  - [정정: `login/start`는 삭제, 시작은 `_rf/login {kind:"codex_app_server", localId?}` → `{attemptId}`. 끝 알림은 `login/finished`가 아니라 `_rf/chatgpt/login/ended {attemptId, ok, localId?, code?}`. gaps §5.1·§5.3] ~~`login/start {localId?}` → 엔진이 `openUrl` 알림 후 결과를 `login/finished {localId}` 또는 오류 코드로 알림.~~ `localId` 없으면 새 계정.
  - `login/cancel`, `accounts/setActive {localId}`, `accounts/rename {localId,label}`, `accounts/signOut {localId}` → `{remoteRevoked: bool}`
- 로그아웃(공식 순서, §5.4의 계정별 Mutex + flock 안에서 전부 수행. 다른 프로세스가 갱신 중이면 잠금을 기다린다): 해당 계정 요청 중단 → 실행 중 app-server 종료 → `revocation_endpoint`(openid-configuration)에 refresh 토큰 폐기(form, `token_type_hint=refresh_token`, 발급 `client_id`), 네트워크·5xx는 3회 백오프 → 로컬 토큰 삭제 → `remoteRevoked=false`면 "원격 해제를 확인하지 못했습니다. ChatGPT 설정에서 앱 연결을 해제할 수 있습니다" 표시. 메타데이터·발급 `client_id`·host ID는 남긴다(같은 계정 재로그인 시 재사용, 공식).
- 버튼 문구 "Continue with ChatGPT"와 로고 사용은 UI/UX 가이드라인을 따른다(PIXEL). Claude 쪽 구독 문구 금지 원칙은 그대로다(ChatGPT 경로만 공식 공개 경로).

## 10. 대상 조건과 CEO 결정 (출시 게이트)

- 공식 개요: 이 기능은 "open-source and locally hosted apps" 대상이고, 유료·원격 호스팅 앱은 interest form을 따로 내야 한다.
- 현재 RF Code 저장소는 비공개다(LICENSE는 MIT). 공개 저장소가 아니면 "open-source" 조건에 맞는지 불명확하다 [변호사·OpenAI 확인 권고].
- 따라서 공개 출시 전 셋 중 하나가 필요하다: (a) 소스 공개(무료 배포) (b) interest form 신청·승인 (c) 이 공급자를 출시 빌드에서 끔(기능 플래그, 1.0 제외). ARCH 권고: (c)로 개발을 진행하고 (a)/(b) 결정 뒤 켠다. 플래그 기본값은 꺼짐.

## 11. 확인 필요·시험 (실계정 없이)

| # | 내용 | 방법 | 담당 |
|---|---|---|---|
| T1 | PKCE·state·nonce 매 시도 새 값, `state` 불일치 400 | 모의 인가 서버 | FORGE |
| T2 | 루프백: 127.0.0.1만, 한 번만, 5분 만료, 다른 경로 404 | 단위·통합 | FORGE |
| T3 | `dynamic_agent_client`를 발급 ID로 저장하지 않음, 발급 ID 없는 콜백은 미완료 | 모의 서버 | FORGE |
| T4 | ID 토큰: 잘못된 서명·iss·aud·exp·nonce·`alg:none`·HS256 거절 | 합성 JWKS | FORGE |
| T5 | 갱신 경합: 두 엔진 프로세스가 동시에 갱신해도 refresh 요청 1회, 회전 토큰 재사용 0회. 추가: 키체인 쓰기 실패 주입(다른 프로세스가 옛 토큰으로 요청 0회), 응답 직후 프로세스 kill(`in_flight` 잔존 → 재로그인, 재사용 0회), 갱신 중 signOut(로그아웃 뒤 키체인 레코드 0건) | 모의 서버가 `refresh_token_reused` 감시, 키체인 계층 실패 주입 | FORGE |
| T6 | 내장 도구 항목·승인 요청이 오면 decline·중단. 항목은 `collabAgentToolCall`·`subAgentActivity`·`imageView`·`imageGeneration`·알 수 없는 타입(예: `futureTool`)·`rfcode` 외 이름공간 `dynamicToolCall`이 모두 `tools_not_isolated`, 허용 목록 항목은 통과 | 모의 app-server | FORGE2 |
| T7 | 패치 도구 끄기·`history.persistence` 키 이름이 v0.172.0에서 유효, 모르는 `-c` 키가 오류인지 무시인지 | 소스 태그 대조, 로그인 없이 `initialize`까지만 | FORGE2 |
| T8 | 갱신 후 재시작 + `thread/resume`이 같은 스레드를 이어 감 | 모의 app-server | FORGE2 |
| T9 | `earliest_refresh_at`과 만료 사이 경계 | 모의 서버 | FORGE |
| T10 | 합성 토큰 문자열이 stdout·stderr·진단·argv에 0건, 모의 실행 후 계정 `CODEX_HOME` 전체(로그·sqlite·rollout 포함)에 `rfct_` 0건, 자식 env에 로그 변수 0건 | 통합 + 모의 app-server(토큰을 env로 받음) | FORGE·FORGE2 |
| T11 | 계정 A 토큰이 계정 B 세션 env에 들어가지 않음 | 두 계정 모의 | FORGE2 |
| T12 | `dynamicTools`가 실제 모델에 보이고 내장 셸이 꺼짐 | 실계정 E2E만(출시 전 CEO 결정) | — |
| T13 | 키체인 접근 창(ad-hoc 서명 업데이트) | 개발 빌드 2회 | BUILD |

## 12. 결과와 위험

- 좋은 점: 토큰이 엔진 밖(앱·디스크 평문·URL)에 나가지 않는다. 도구 실행 경로가 BYOK와 같다.
- 위험: `dynamicTools`·`experimentalApi`는 실험 API다. 버전 고정과 T6·T8 회귀 시험으로 막고, 바뀌면 버전 올림 PR에서 드러난다.
- 위험: 앱 크기 추가(§8.2). 위험: Preview 제한(필드·도구 미지원, 사용량 공유)은 OpenAI 쪽 변경에 따른다.
- 위험: T12가 실계정 없이 닫히지 않는다. 그 사이 §6.1 이중 장치와 시작 검사가 안전장치다.

## 13. 인계

- FORGE: `auth/chatgpt`(§3·§4·§5.4 직렬화·§9 로그아웃). T1~T5·T9·T10.
- FORGE2: `provider/codex_app_server`(§5·§6·§7 매핑), 동봉 빌드(§8), x64·DMG 실측. T6~T8·T10·T11.
- SWIFT: #30 뒤 §9 계약 연결, 오류 코드 안내, 기능 플래그(§10).
- PIXEL: "Continue with ChatGPT", 계정 선택·이름 바꾸기·로그아웃(원격 미확인 문구), 사용량 링크.
- BUILD: VerifyBundle에 `codex-app-server` 행, 릴리스 해시 고정, T13.
- GUARD: §3.4·§4·§5.4·§6·§7을 HIGH 기준으로.

## 14. CEO 결정 필요

1. 출시 조건(§10): 소스 공개 / interest form / 1.0 제외(플래그) 중 선택. ARCH 권고는 플래그로 개발하고 결정 후 켬.
2. `agent_name_hint`·`clientInfo.name` = "RF Code" 고정.
3. 동봉 크기 수용(arm64 약 237 MB 추가) 또는 §1.1 직접 구동 재검토.
4. 출시 전 실계정 E2E(T12) 시행 여부.
