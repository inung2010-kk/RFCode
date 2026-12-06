# ADR 0006: 작업 이벤트 — 파일 읽기·수정, 명령 실행, 시험 결과

- 상태: 제안(FORGE, 2026-12-06). ATLAS 지시: 리디자인 A의 대화 작업 표(#91 `WorkTable`)와 시험 결과 칸(#92 `TestRun`)을 가짜 데이터 대신 엔진 이벤트로 채운다.
- 기준: main c7a8e0b. ADR 0002 §4.4(tool_use/tool_result 짝 맞춤), §7(오류는 코드만), ADR 0005 §2.2(`_rf/*` 알림, `seq`).
- 범위: 엔진 → 앱 알림 1개(`_rf/work`)의 모양, 공급자 도구를 작업 종류로 바꾸는 규칙, 비밀 거르기. 화면은 SWIFT, 문구는 PIXEL.

## 1. 결정

1. 알림 이름은 `_rf/work`이고, 대화 1개의 도구 호출 1개를 `item` 1개로 나른다. ACP `session/update`의 `tool_call`은 쓰지 않는다. 줄 수·통과 수를 넣을 자리가 없어 결국 `_meta`에 우리 필드를 넣게 되고, 앱이 두 모양을 함께 읽어야 하기 때문이다.
2. 같은 `id`로 두 번 온다. 시작할 때 `state:"running"`, 끝날 때 `done` 또는 `failed`이다. 앱은 `id`로 덮어쓴다. 끝 알림이 오지 않고 턴이 끝나면(취소, 공급자 오류) 앱은 그 행을 `failed`로 그린다.
3. 앱에 나가는 문자열(`path`, `command`, 시험 `name`)은 **모두** `redact::redact`를 거친다(§4). 도구 출력 본문은 나가지 않는다. 줄 수와 통과·실패 수만 나간다.
4. 엔진이 종류를 정한다. 모르는 도구는 보내지 않는다(작업 표에 없는 종류를 앱이 추측하지 않게 한다).

## 2. 모양

```
_rf/work = { sessionId, seq, item: WorkItem }
WorkItem = { id: string,                          // 공급자의 도구 호출 id
             kind: "read" | "edit" | "run" | "test",
             state: "running" | "done" | "failed",
             path?: string,                       // read·edit
             lines?: int,                         // read, done일 때
             added?: int, removed?: int,          // edit, done일 때
             command?: string,                    // run·test
             passed?: int, failed?: int,          // test, done·failed일 때
             cases?: [{ name: string, passed: bool }] }  // test, 많아야 200개, 실행 순서
```

- `path`·`command`는 1 KiB, `cases[].name`은 256 B까지다. `redact`를 거친 **뒤** 문자 경계에서 자른다(먼저 자르면 비밀의 앞부분만 남아 거르기에 걸리지 않을 수 있다).
- `seq`는 ADR 0005 §2.2와 같은 엔진 전체 수열이다. 앱은 같은 `id`에서 받은 것보다 작은 `seq`를 버린다.
- `run`이 끝났을 때 출력이 시험 결과로 읽히면 `kind`를 `test`로 바꿔 보낸다. 앱은 같은 `id`의 `run` 행을 시험 결과 칸으로 바꾼다. `test`인데 `passed`·`failed`를 읽지 못하면 두 필드를 빼고 보낸다(#92 "No tests ran"과 구별된다).
- `failed`(state)는 도구가 오류로 끝난 경우다. 시험이 실패한 경우는 `state:"done"`에 `failed>0`이다. 시험 명령이 0이 아닌 코드로 끝나 공급자가 오류로 표시해도 결과를 읽었으면 `done`이다.

## 3. 공급자 도구 → 종류 (claude_code)

| 도구 | 종류 | 필드 |
|---|---|---|
| `Read` | read | `path`=`file_path`, `lines`=결과 줄 수 |
| `Edit`, `MultiEdit` | edit | `path`, `added`/`removed`=old·new의 앞뒤 공통 줄을 뺀 줄 수(편집마다 합산) |
| `Write` | edit | `path`, `added`=내용 줄 수, `removed`=0 (덮어쓴 옛 내용은 모른다) |
| `Bash` | run → test | `command`. 결과에서 cargo test, swift test/XCTest, pytest, jest·vitest 요약을 읽는다 |
| 그 밖 | 보내지 않음 | Glob·Grep·Task 등은 이번 범위 밖 |

- 카드 본문은 `MAX_CARD_BYTES`(4 KiB)로 잘리지만, 작업 항목은 자르기 **전** 결과 전체(한 줄 상한 `MAX_LINE_BYTES` 안)에서 읽는다. 시험 요약은 출력 끝에 있기 때문이다. 요약이 없으면 개수를 빼고 보낸다.
- codex_app_server, byok는 아직 도구 카드를 앱에 보내지 않는다(byok 에이전트 루프는 E3). 붙일 때 이 표에 행을 더한다.

## 4. 비밀 거르기 (`redact`)

표시용 필터다. 비밀 보관을 막는 장치가 아니며, 모자라게 거르기보다 많이 거르는 쪽을 택한다. 걸린 부분은 `[redacted]`로 바꾸고 나머지(구분자 포함)는 그대로 둔다.

- 이름이 비밀인 값: `KEY`·`TOKEN`·`SECRET`·`PASSWORD`·`PASSWD`·`AUTHORIZATION`·`BEARER`·`CREDENTIAL`·`COOKIE`를 (대소문자 무시) 포함하는 이름의 `NAME=v`, `NAME="v"`, `NAME= v`, `--name v`, `--name=v`, `name: v`, `name:v`, JSON `"name": "v"`, 쿼리·조각 `?token=v&...`, `#token=v`. 이름이 `=`·`:`로 끝나거나 단독 `:`·`=`가 사이에 있어도 다음 낱말을 가린다.
- 처리 시간은 입력 길이에 비례한다(1 MiB 입력 1초 안, 시험으로 확인).
- 알려진 형식: `sk-`, `ghp_`, `github_pat_`, `xoxb-`, `AKIA`, `AIza`, `eyJ`(JWT) 등 접두사로 시작하는 12자 이상 낱말.
- 긴 덩어리: 32자 이상이며 영문·숫자가 섞이고 `/`·`.`이 없는 낱말(16진 키, base64). 경로와 파일 이름은 `/`·`.` 때문에 걸리지 않는다.
- URL 사용자 정보: `scheme://user:pass@host`의 `user:pass`.

## 5. 시험

- `tests/redact.rs`: 위 네 경우를 경로·명령 인자·시험 이름 각각에 넣고 합성 값이 출력에 남지 않는지, 평범한 경로·명령은 바뀌지 않는지 본다. 값은 모두 합성이다.
- `tests/claude_code_work.rs`(PR B): 기록된 tool_use/tool_result로 `_rf/work` 순서·필드·`kind` 전환을 보고, 비밀이 섞인 `file_path`·`command`·시험 이름이 알림 JSON 어디에도 남지 않는지 본다.

## 6. 작업 나누기

1. PR A(이 문서 + `redact` + 시험): FORGE.
2. PR B(`claude_code::work` 변환, 디코더가 `Event::Work`를 `Tool`/`ToolResult` 바로 뒤에 낸다): FORGE. `Event::Work`를 `{sessionId, seq, item}`으로 감싸 `_rf/work`로 보내는 것은 claude_code 턴이 `session/prompt`에 연결될 때(Opener) 그 자리에서 한다.
3. 앱: `_rf/work`를 `WorkTableModel`·`TestRunModel`로 바꾸기: SWIFT.

## 7. 위험·미확인

- 거르기는 형식 기반이라 짧고 평범하게 생긴 비밀(예: 8자 비밀번호를 위치 인자로 넘긴 경우)은 놓칠 수 있다. 출력 본문을 보내지 않는 것이 1차 방어다.
- 다음 형태는 가리지 못하거나 일부만 가린다(LOW, 표시 1 KiB·출력 본문 미전송으로 완화): `Authorization: Basic v`(`Basic`만 가려지고 v는 형식에 따름), `TOKEN=$'v'`, 셸 이스케이프 `TOKEN=\"v\"`, 중첩 JSON에서 이름과 값이 다른 낱말로 떨어진 경우, 이름이 비밀을 뜻하지 않는 짧은 플래그(`-p v`, `-u user:pass`, `--auth v`).
- `redact`는 입력의 앞 64 KiB만 읽고 돌려준다(시간·메모리 상한). URL 사용자 정보는 재귀 없이 반복문으로 처리해 입력이 스택을 키우지 않는다.
- 시험 요약 형식은 도구 버전마다 다를 수 있다. 읽지 못하면 개수 없이 보낸다(틀린 숫자보다 낫다).
