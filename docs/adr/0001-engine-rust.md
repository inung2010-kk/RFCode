# ADR 0001: rf-engine을 Rust로 전환

- 상태: 제안(ARCH, 2026-11-28). GUARD 승인(#11). 개정 1(11-28): §4.2 상한 초과 처리, GUARD #14 HIGH 대응. CEO는 Rust 즉시 전환을 승인했다(작은 런타임 우선).
- 기준: main e072e6e. 설계 문서 RF-ENGINE-ARCH v1.5.4(이하 "설계"), Mac S1·S2 계획(§9.1 결정).
- 대체 범위: 설계의 "엔진 언어 = TypeScript(Bun) 단일 바이너리"만 대체한다. 기능 범위, 보안 조건, wire 계약, Mac SwiftUI 구조는 그대로 둔다.
- 표기: [추정]은 실측 전 값, [확인 필요]는 공식 문서나 실측으로 닫아야 하는 항목이다. 성능 수치(크기·시작 시간·메모리)는 이 문서에 쓰지 않는다. BUILD 실측으로만 기록한다.

## 1. 결정

1. 엔진은 Rust로 새로 구현한다. 위치는 `engine-rust/`(단일 crate로 시작, §4.1)이고, 산출물 이름은 그대로 `rf-engine`(`Contents/Helpers/rf-engine`)이다.
2. 기존 `engine/`(Bun)은 동결한다. 신규 기능을 넣지 않는다. 지우지 않고 계약 대조용으로 둔다. 제거는 §9 대조표가 모두 채워진 뒤 별도 PR(GUARD 검토)로 한다.
3. wire 계약은 바꾸지 않는다. `engine/protocol-examples/*.json`이 두 엔진의 공통 적합성 시험이다. Rust 엔진은 이 파일을 그대로 재생해 통과해야 한다. 예외는 §3.3의 3건뿐이고, 각각 소비자 영향을 적었다.
4. Mac 앱(SwiftUI, RFEngineKit)은 바꾸지 않는다. 바뀌는 것은 패키징 입력(엔진 바이너리 경로)과 엔진 권한 목록(§6)뿐이다.
5. 1차 대상은 macOS(arm64·x86_64, 최소 14)다. Windows는 같은 코드에서 OS 어댑터만 바꿔 재사용하는 것을 목표로 하고, 1차에서는 "빌드 가능 여부"까지만 확인한다(§7).

## 2. 이유와 버리는 것

- 이유: CEO가 작은 런타임을 우선했다. Bun 단일 바이너리는 JS 런타임과 JIT를 함께 싣는다. Rust 네이티브 바이너리는 런타임을 싣지 않는다. 실제 크기 차이는 BUILD가 잰다.
- 따라서 사라지는 설계 항목:
  - 엔진 권한 `com.apple.security.cs.allow-jit`. JIT가 없으므로 엔진 권한 목록을 빈 목록으로 둔다(§6).
  - 설계 MEDIUM-2(JS 묶음이 서명 범위 밖일 위험)와 LOW-C의 대안 1~4. 엔진 밖에서 읽는 실행 코드가 없으므로 이 위험은 구조적으로 없어진다. 시험은 "Mach-O 1바이트 변조 → 실행 거부"로 바꾼다(§6).
  - Bun FFI 키체인. Rust에서 Security.framework를 직접 부른다(§5).
- 잃는 것: TS로 이미 쓴 E1(initialize)과 시험을 다시 쓴다. 의존 crate의 공급망 검토가 새로 생긴다(§8).

## 3. wire 계약 (변경 없음이 기본)

### 3.1 그대로 지킬 동작 (현 Bun 구현 기준, 시험으로 고정)

| 항목 | 동작 |
|---|---|
| 전송 | stdin/stdout, UTF-8, 한 줄에 JSON-RPC 2.0 메시지 하나, `\n`로 끝남. 줄 끝 `\r` 하나는 떼고 읽음 |
| 줄 상한 | `\n`을 뺀 8 MiB(8,388,608 바이트). 끝나지 않은 꼬리도 같은 상한. 넘거나 stdin 읽기가 실패하면 stderr 한 줄 남기고 exit 2 |
| stdin EOF | 정상 종료, exit 0 |
| stdout | 프로토콜 메시지만. 진단은 stderr에 `rf-engine: ` + 메시지 최대 200자, 제어문자(C0·DEL·C1·U+2028·U+2029)는 공백으로 |
| 파싱 실패 | 잘못된 UTF-8·JSON → `-32700 "Parse error"`, id null |
| 배치(배열)·객체 아님 | `-32600 "Invalid Request"`, id null |
| `jsonrpc != "2.0"`, id가 문자열·정수 아님 | `-32600`, id는 유효할 때만 되돌림 |
| params | 있으면 객체 또는 배열만(현 TS는 배열도 받음). 아니면 `-32600` |
| 응답(메서드 없음, result/error 있음) | 요청하지 않은 응답은 버림. stderr에 모양만 기록 |
| 알림 | 응답하지 않음 |
| initialize | 1회만. 두 번째는 `-32600 "Already initialized"`, params가 틀리면 `-32602 "Invalid params"`, 그 전 다른 요청은 `-32002 "Not initialized"`, 없는 메서드는 `-32601` |
| 처리기 실패 | `-32603 "Internal error"`. 이유(경로·공급자 문구)는 응답에 넣지 않고 stderr에 메서드 이름만 |

### 3.2 적합성 시험 방식

- Rust 통합 시험이 `../engine/protocol-examples/*.json`을 읽고, 실제로 빌드한 `rf-engine`에 `send`를 쓴 뒤, 받은 줄을 JSON 값으로 비교한다(`expect: null`은 "응답 없음"으로 본다). 필드 순서는 비교하지 않는다. Swift도 이 파일로 디코딩을 시험하므로(S3) 경로는 바꾸지 않는다.
- 같은 시험을 Bun 엔진에도 돌릴 수 있게 엔진 경로를 인자로 받는다. 두 엔진이 같은 결과를 내면 계약이 유지된 것이다.
- Bun 제거 PR에서 fixture를 루트 `protocol-examples/`로 옮기고 Swift·Rust 시험 경로를 함께 고친다.

### 3.3 Rust에서 달라지는 3건 (계약 변경, 소비자 영향 명시)

| # | 입력 | 현 TS | Rust | 소비자 영향 |
|---|---|---|---|---|
| C1 | id가 `1.0` 같은 정수값 실수 | 정수로 받아 `1`로 되돌림 | 같게 맞춤: 소수부 0이고 ±(2^53−1) 안이면 정수로 받아 정수로 되돌림 | 없음 |
| C2 | id 정수가 ±(2^53−1) 밖 | 정밀도를 잃은 값으로 되돌림 | `-32600`, id null | 없음. Swift 클라이언트 id는 0부터 증가하는 작은 정수 |
| C3 | 짝 없는 서러게이트 escape(`"\ud800"`) | 받음 | `-32700 Parse error`(Rust 문자열은 이를 담을 수 없음) | 없음. Swift `JSONEncoder`는 이런 escape를 만들지 않음 [확인 필요: S2a 시험으로] |

- 세 건 모두 fixture `engine/protocol-examples/edge-cases.json`(신규, R1)에 넣는다. Bun은 C1만 맞고 C2·C3은 다르므로, 대조 시험에서 C2·C3만 "Rust 기준"으로 표시한다.
- 중복 키는 두 엔진 모두 뒤의 값을 쓴다. 시험으로 고정한다.

## 4. 프로세스와 I/O 구조

### 4.1 모듈과 소유권 (FORGE #8·#9의 단일 crate를 기준으로)

FORGE의 #8·#9(열린 PR)는 단일 crate `engine-rust/`(package `rf-engine`, lib + bin)로 시작했다. ARCH는 이 구조를 그대로 채택한다. workspace로 나누는 것은 아래 조건이 생길 때만 한다.

```
engine-rust/
  Cargo.toml, Cargo.lock, rustfmt.toml     FORGE 소유(공유 설정·lint·release profile)
  src/
    jsonrpc.rs     줄 분리(8 MiB)·파싱·인코딩, I/O 없음           FORGE (#8)
    server.rs      Connection: initialize, 디스패치, 에러 코드    FORGE (#9)
    main.rs        stdio 진입점                                   FORGE (#9)
    io/            reader·writer·dispatcher, 취소 토큰, 종료 순서  FORGE (R2)
    session/, provider/                                           FORGE
    os/            trait + macos.rs(+ windows.rs): 프로세스 그룹 spawn·종료, env 허용 목록, realpath·링크 거절   FORGE2
    tools/guard/, tools/approval/, trust/   E4·E5·E14              FORGE2
    secrets/       SecretStore trait + 메모리 구현                FORGE2
  tests/           fixture 재생(contract.rs), stdio·파이프(stdio.rs), 이후 시험
```

- 규칙
  - `#[cfg(target_os = ...)]`는 `os/`와 `secrets/` 밖에 쓰지 않는다. 다른 곳에 나오면 리뷰에서 거절한다. 두 곳에는 시험용 가짜 구현(가짜 spawner, 메모리 비밀 저장소)을 함께 둔다.
  - `os/`·`secrets/`의 trait 시그니처를 바꿀 때는 FORGE와 FORGE2가 서로 리뷰한다. 공유 `Cargo.toml` 변경은 FORGE2가 FORGE에게 요청한다.
  - FORGE2의 G0(#10, `contracts/shell-guard/`)는 저장소 루트 계약 데이터다. `engine/protocol-examples/`와 같은 위치 원칙(엔진 밖)을 따른다.
- workspace로 나누는 조건
  - (a) `unsafe`가 필요할 때: #8은 crate 전체에 `unsafe_code = "forbid"`를 둔다. 키체인은 먼저 안전한 래퍼 crate(`security-framework`, §5)로 시도한다. 직접 FFI가 필요하면 `crates/rf-keychain`을 따로 만들고 그 crate에서만 unsafe를 허용한다. 본체의 forbid는 유지한다.
  - (b) Windows 전용 의존성이 macOS 빌드에 끌려 들어올 때.
  - (c) 한 모듈 PR이 400줄 규칙을 반복해서 넘길 때.

### 4.2 실행 구조

- 비동기 실행기: tokio, `current_thread` 런타임. 취소, 자식 프로세스, 공급자 HTTP 스트림, 시간 제한이 동시에 돌기 때문에 필요하다. 사용 기능은 필요한 것만 켠다(`rt`, `io-std`, `io-util`, `process`, `sync`, `time`, `macros`). 키체인 같은 막히는 호출은 `spawn_blocking`으로 돌린다. 기능 목록은 R1·R2에서 확정한다.
- 작업 셋:
  - reader: stdin을 읽어 LineFramer(8 MiB)로 자르고 파싱한다. 제어 메시지(`session/cancel` 알림, 엔진이 보낸 요청에 대한 응답, 즉 승인 결과)는 큐를 거치지 않고 바로 처리한다(취소 토큰 켜기, oneshot 채우기). 나머지 요청은 dispatcher 큐로 보낸다.
  - dispatcher: 요청마다 작업을 띄운다. 동시에 처리하는 요청 수에 상한을 둔다(32 [추정, T1]).
  - 상한이 찼을 때(개정 1, GUARD #14 HIGH 대응, 안 A 채택): reader는 슬롯을 기다리지 않는다. `try_acquire`로 슬롯을 얻지 못하면 그 요청에 바로 에러 `-32001 "Server busy"`(id는 요청 id, data 없음)로 응답하고 다음 줄을 읽는다. 대기열은 두지 않는다. 그래서 슬롯이 가득 차도 `session/cancel`, 승인 응답, stdin EOF는 언제나 읽힌다.
    - 안 B(작업 안에서 슬롯 대기 + 취소 select + 대기 수 상한)를 고르지 않은 이유: 대기 수 상한이 또 하나의 넘침 규칙을 낳고, 대기 중 요청의 취소·종료 경로가 늘어 시험 범위가 커진다. 앱의 실제 동시 요청 수는 상한보다 훨씬 작으므로(T1) 정상 사용에서는 거절이 나오지 않는다.
    - 소비자 영향(계약 추가): 새 에러 코드 1개. Swift는 이를 일반 요청 실패로 처리하면 된다(재시도 없음). 승인 대기(R5)는 엔진이 보낸 요청이라 이 상한과 무관하다.
    - 코드 값 `-32001`은 JSON-RPC 서버 예약 범위(-32000~-32099)이고 `-32002 Not initialized`와 겹치지 않는다. ACP가 이 값을 다른 뜻으로 쓰는지는 [확인 필요, A1과 함께].
  - writer: stdout을 가진 유일한 작업이다. 크기 제한 있는 채널(64 메시지 [추정, T2])로 메시지를 받아 쓰고 flush한다.
- 불변식 (GUARD 회귀 사례에 대응)
  - I1 양방향 쓰기 교착 없음: reader는 stdout에 쓰지 않는다. reader가 기다릴 수 있는 곳은 출력 채널 하나뿐이다(클라이언트가 stdout을 안 읽어 채널이 찼을 때). 슬롯·작업 완료·처리기는 기다리지 않는다(개정 1). 클라이언트가 stdout을 계속 읽는 한 진행이 보장된다. 시험: (a) 클라이언트가 stdout을 읽지 않고 요청 1만 개를 보낸 뒤 읽기 시작해도 1만 개 모두 결과 또는 `-32001` 응답이 오고, 엔진 메모리는 줄 상한 × 채널 용량을 넘지 않는다. (b) 슬롯이 모두 찬 상태(시험에서는 in_flight=1)에서 `session/cancel`이 진행 중 작업을 끝내고, stdin EOF가 grace(T3) 안에 종료시킨다(GUARD #14 probe P1·P2).
  - I2 알림 무음 누락 없음: 출력 채널에는 `send().await`만 쓴다. `try_send`처럼 버릴 수 있는 호출은 쓰지 않는다(clippy `disallowed_methods`로 막음). 쓰기 실패는 버리지 않고 종료 경로로 보낸다. 시험: 느린 클라이언트에게 알림 1만 개를 보내도 개수와 순서가 그대로다.
  - I3 writer 종료 뒤 fd 처리: fd 1은 writer만 쓴다. `print!`·`println!`·`dbg!`는 clippy `print_stdout`·`dbg_macro` deny로 막고(#8 Cargo.toml에 있음), 진단은 stderr 전용 함수로만 쓴다. 종료 순서는 다음과 같다: 입력 종료 → 새 요청 거절 → 진행 중 작업 취소(2초 [추정, T3]) → 자식 프로세스 그룹 종료 → writer가 채널을 비우고 flush → writer 작업 join → 프로세스 종료. fd 1을 직접 닫지 않는다. 종료 전에 writer가 끝났는지 확인한다.
- stdout이 EPIPE이면 상대가 사라진 것으로 보고 stdin EOF와 같은 종료 경로를 탄다. exit 0, stderr 한 줄. Rust 표준 라이브러리는 SIGPIPE를 무시로 두므로 쓰기는 에러로 돌아온다.
- panic: release profile은 `panic = "abort"`. 처리기 실패는 `Result`로 `-32603`을 만든다. panic은 버그로 보고 엔진을 멈춘다. 앱은 자동으로 재기동하지 않는다(설계 LOW-2). 진행 중이던 승인은 앱 쪽에서 거절로 처리한다(S2b).

### 4.3 취소

- 프롬프트 하나에 취소 토큰 하나를 둔다. `session/cancel`이 오면 토큰을 켠다. 토큰이 켜지면 하위 작업이 차례로 끝난다.
  - 공급자 HTTP 스트림: 해당 future를 버리면 연결이 닫힌다.
  - 도구 프로세스: 프로세스 그룹에 SIGTERM, 2초 [추정, T4] 뒤 SIGKILL(설계 E9).
  - 대기 중인 승인: 거절로 끝낸다. 취소 뒤에 도착한 승인 응답은 버린다(id 대응 표에서 지움).
- 프롬프트 응답은 ACP `stopReason: "cancelled"`. 필드 이름은 ACP 현재 버전으로 [확인 필요](S2 계획 §10과 같은 미확인 항목).
- 시험: 취소 뒤 그 프롬프트의 `session/update`가 더 나오지 않는다. 자식 프로세스와 그 자손이 모두 사라진다.

### 4.4 자식 프로세스 (bash 도구 E9, 로그인 셸 PATH)

- `std::process::Command`로 띄운다. `process_group(0)`, `env_clear()`, 그다음 설계 §2.4의 허용 목록(LOW-A 조건 포함). stdin은 null, stdout·stderr는 pipe. 셸은 `/bin/zsh -f -c`(설계 v1.5.3).
- 출력 상한과 백프레셔: 자식 출력은 도구마다 정한 상한까지 메모리에 받고, 넘으면 자르고 표시한다. 상한 뒤에도 pipe는 계속 읽어 버린다. 안 읽으면 자식이 막힌다.
- ARCH 실측(scratch, std만 쓴 rustc 1.99.1, 저장소 밖 시험):
  - Rust가 띄운 `/bin/zsh -f -c 'yes | head -1'`에서 `yes`의 종료 상태는 141(SIGPIPE)이고 18 ms에 끝났다. 자식의 SIGPIPE는 기본 동작으로 돌아가 있다.
  - `process_group(0)`으로 띄운 자식은 pgid가 pid와 같았다.
  - fd 상속 여부는 이 실측으로 단정하지 않는다. R5에서 "엔진이 연 파일의 fd 번호가 자식의 /dev/fd에 없음"으로 시험한다.

## 5. 키체인과 비밀

- macOS: Security.framework의 generic password(`SecItemAdd`·`SecItemCopyMatching`·`SecItemUpdate`·`SecItemDelete`)를 부른다. 바인딩은 `security-framework` crate 또는 직접 FFI다. crate 버전과 라이선스는 E13 PR에서 [확인 필요]. 서비스·계정 이름은 설계 E13 그대로 둔다.
- 기존 항목 이전은 없다. Bun 엔진은 출시된 적이 없다.
- 접근 제어: 항목을 만든 실행 파일(엔진)의 서명에 묶는 기본 동작을 쓴다. 설계 §2.4 결정 7(서명 요구사항 검사 1차 제외)의 근거가 이 동작이다. 남는 위험은 설계 LOW-B와 같다.
  - ad-hoc 서명 개발 빌드는 빌드마다 서명이 바뀌어 접근 확인 창이 뜰 수 있다. 개발 메모로 둔다.
  - data protection keychain(`kSecUseDataProtectionKeychain`)은 권한과 프로비저닝 요구가 있어 1차에 쓰지 않는다 [확인 필요].
- 메모리: 키는 `zeroize`로 지우는 전용 타입에 담는다. `Debug`·`Display`는 `<redacted>`만 낸다. 키는 argv·env·stderr·로그에 쓰지 않는다(설계 시험 (8): 키 문자열 0건을 Rust 산출물에도 그대로 적용).
- Windows는 Credential Manager로 한다. 1차에서는 구현하지 않고 trait만 맞춘다.

## 6. 서명·권한·패키징 (BUILD·SWIFT 영향)

| 항목 | 지금(Bun) | Rust |
|---|---|---|
| 엔진 권한 | `allow-jit` | 빈 목록. `packaging/rf-engine.entitlements`는 빈 dict로 두고, `verify-bundle.sh`의 `ENGINE_ENTITLEMENTS`도 빈 값으로 바꾼다 |
| 금지 권한 | DYLD 환경변수·get-task-allow·disable-library-validation | 그대로 |
| DYLD 주입 거절 시험 | 있음 | 그대로(hardened runtime). Rust 바이너리로 다시 실측 |
| 변조 시험 | `__BUN` 구역 1바이트 | `__TEXT` 1바이트 → `codesign --verify --strict` 실패 또는 실행 거부. 실측 없이 통과로 적지 않음 |
| 빌드 입력 | `bun run build` → `engine/dist/rf-engine` | `cargo build --release --target aarch64-apple-darwin`·`x86_64-apple-darwin` → `lipo`로 합침. `MACOSX_DEPLOYMENT_TARGET=14.0` |
| 서명 순서 | 안쪽부터, `--deep` 금지 | 그대로 |

- release profile 후보: `lto`, `codegen-units = 1`, `strip = true`, `panic = "abort"`, `opt-level`은 3과 "s"를 BUILD가 재서 정한다.
- 영향받는 파일(main 기준): `apps/macos/packaging/rf-engine.entitlements`, `apps/macos/scripts/verify-bundle.sh`, `apps/macos/scripts/package-app.sh`(기본 엔진 경로), `apps/macos/Tests/PackagingTests/EngineHardeningTests.swift`(`allow-jit` 기대값. 변조 시험은 SWIFT #12(main 596cdcd)에서 `__bun`이 없으면 `__TEXT,__text`를 바꾸도록 이미 바뀜). 이 파일들은 R3에서 BUILD와 SWIFT가 함께 고치고 GUARD가 검토한다. 그 전까지 Bun 경로는 지금 그대로 동작해야 한다.

## 7. Windows 차이 (1차는 빌드 가능 여부까지만)

| 영역 | macOS | Windows |
|---|---|---|
| 프로세스 묶음 종료 | 프로세스 그룹 + SIGTERM→SIGKILL | Job Object(`KILL_ON_JOB_CLOSE`) + `TerminateJobObject`. 신호 없음 |
| bash 도구 셸 | `/bin/zsh -f -c` | zsh 없음. 셸 가드(E4)가 POSIX/zsh 문법 기준이라 그대로 못 씀. 별도 설계 [확인 필요] |
| 경로 | realpath, APFS 기본 대소문자 무시 | `canonicalize`가 `\\?\` 경로를 냄, 대소문자 무시, 예약 이름(CON 등), reparse point |
| 링크 따라가지 않기 | `O_NOFOLLOW`·`openat` | `FILE_FLAG_OPEN_REPARSE_POINT` |
| 비밀 | 키체인 | Credential Manager |
| stdio 종료 | EOF·EPIPE | EOF·`ERROR_BROKEN_PIPE`/`ERROR_NO_DATA` |

- 1차에서 할 일: `cargo check --target x86_64-pc-windows-msvc`가 되는지만 본다. 타깃 설치와 링커 유무에 따라 안 될 수 있고, 안 되면 원인을 기록한다. Windows 실행 시험은 하지 않는다.

## 8. 의존성 규칙

- 처음에 허용하는 것: `serde`, `serde_json`(#8에 있음), `tokio`(기능 최소, R2에서 추가). 그 밖의 crate는 PR마다 이유, 라이선스(MIT·Apache-2.0·BSD·ISC·Unicode 계열만), 대안을 적는다. GPL·AGPL은 쓰지 않는다.
- `Cargo.lock`을 커밋한다. CI 검사: `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test`. `cargo deny`(라이선스·advisory)는 도입 여부를 R1에서 FORGE가 정한다.
- opencode를 포함한 타사 코드는 복사하지 않는다. 구조 참고만 한다.
- HTTP·TLS(공급자 연결)는 공급자 이식 PR에서 정한다. 후보는 `reqwest`(rustls)와 `hyper` 직접 사용이다. https만 허용, origin 고정, 리다이렉트 안 따름 같은 설계 조건은 그대로다.

## 9. Bun 대비 기능 대조표 (제거 판단 기준)

| 설계 항목 | Bun 상태(main) | Rust 이식 PR | 비고 |
|---|---|---|---|
| E1 stdio·initialize | 완료 | R1·R2 | fixture 재생 |
| 줄 상한·EOF·stderr 형식 | 완료 | R2 | §3.1 |
| stdout EPIPE 종료 | 처리 없음 | R2 | §4.2, Rust에서 새로 정함 |
| E4 셸 가드, E5 승인 | 미착수 | FORGE2 | 설계 그대로 |
| E9 bash·PATH | 미착수 | FORGE2(R5) | §4.4, LOW-A 시험 |
| E13 키체인 | 미착수 | FORGE2 | §5 |
| E14 보호 경로·폴더 신뢰 해시 | 미착수 | FORGE2 | 설계 v1.5.3 |
| 공급자(OpenAI 호환, BYOK) | 미착수 | FORGE | §8 HTTP |
| B1 권한·변조·DYLD | Bun 기준 | R3(BUILD·SWIFT) | §6 |

- Bun 제거 PR 조건: 모든 행의 Rust 열이 병합됐고, GUARD가 승인했고, 앱 기본 엔진이 Rust로 바뀐 뒤 통합 시험이 통과했을 것.

## 10. PR 순서 (각 400줄 이하, 줄 수는 [추정, T5])

1. R1 FORGE: #8(R1a 골격·줄 분리)과 #9(R1b stdio·initialize·계약 시험). 열린 PR, GUARD 검토 대기. `edge-cases.json`(C1~C3)이 빠져 있으면 R1c 또는 R2에 넣는다.
2. R2 FORGE: stdio 루프(reader·dispatcher·writer), I1~I3 시험, 8 MiB→exit 2, EOF·EPIPE→exit 0.
3. R3 BUILD+SWIFT: 패키징 입력을 Rust로 바꾸는 선택지(`--engine` 기본값은 R3 끝까지 Bun 유지), 엔진 권한 빈 목록, 변조·DYLD 시험 갱신과 실측 기록, release 크기·시작 시간·유휴 메모리 측정(명령·조건·결과 보존).
4. R4 SWIFT: S2b 통합 시험을 실제 Rust 엔진으로 돌림(시작·재시작·종료·취소).
5. R5 이후: FORGE2(os/·secrets/, E9·E14·E13, 가드·승인), FORGE(세션·공급자). 순서는 FORGE·FORGE2가 정해 ATLAS에 올린다.

## 11. 검증·미확인

- 확인함: main e072e6e의 Bun 엔진 동작(§3.1은 `engine/src/protocol/*.ts`와 fixture를 읽고 정리), 패키징·검사 스크립트의 `allow-jit`·`__bun` 의존, 로컬 rustc·cargo 1.99.1, §4.4 실측 2건.
- 미확인: Rust release 바이너리의 크기·시작 시간·메모리(BUILD), 빈 권한 목록에서 hardened runtime·공증 통과(B1, 공증은 회사 인증서가 필요해 지금은 하지 않음), 키체인 crate 선택, ACP 취소 필드 이름, Windows 타깃 빌드 가능 여부, tokio 기능 목록.

### 11.1 [추정]·[확인 필요] 항목의 확인 방법

값은 상수 파일 한 곳에 둔다(`src/limits.rs` 제안, 설계 §9.1 결정 8과 같은 방식). 실측 결과는 해당 PR 본문에 명령·조건·결과로 남기고, 이 표의 "결과" 칸을 후속 문서 PR로 채운다.

| # | 항목 | 확인 방법(통과 기준) | 담당·시점 | 결과 |
|---|---|---|---|---|
| T1 | 동시 요청 상한 32 | stdio 시험으로 느린 처리기 요청 100개를 보낸다. 33번째부터는 바로 `-32001` 응답이 오고 reader는 계속 읽는지(뒤에 보낸 cancel이 처리되는지) 본다(개정 1). 앱의 실제 최대 동시 요청 수(S2a `EngineConnection` pending 수)보다 크면 통과 | FORGE R2, SWIFT 값 회신 | 엔진 쪽 통과(2026-11-30 SWIFT, main cf0d40b + 시험 전용 `examples/slow_engine`(PR #28)): 느린 요청 100개 → id 1~32 처리, id 33~100(68개)은 바로 `-32001`, 뒤에 보낸 cancel 처리됨. 앱 쪽 값 미측정: 제품 코드에 아직 `request` 호출자가 없다(S3 `EngineClient` 전). 계측점 `JSONRPCConnection.peakPending`을 넣었고, S3 이후 실사용 값을 이 칸에 적는다 |
| T2 | 출력 채널 64 | I1·I2 시험(알림 1만 개, 느린 클라이언트)에서 순서·개수가 같고, 엔진 RSS 증가가 8 MiB × 64 이하인지 본다(`/usr/bin/time -l` 최대 RSS) | FORGE R2 | 미측정 |
| T3 | 종료 시 취소 대기 2초 | 취소에 응하지 않는 가짜 처리기로 stdin을 닫는다. 2초 ±0.2초 안에 exit 0이고, writer flush 뒤 끝나는지 본다. 앱 종료 대기(S2 계획 3초)보다 짧아야 함 | FORGE R2, SWIFT S2b 대조 | 미측정 |
| T4 | SIGTERM→SIGKILL 2초 | SIGTERM을 무시하는 자식(`trap '' TERM; sleep 60`)과 그 손자를 띄운다. 2초 뒤 그룹 전체가 사라지고 좀비가 없는지 본다(`ps -g <pgid>` 0줄) | FORGE2 E9 | 미측정 |
| T5 | PR당 400줄 | PR마다 `git diff --stat origin/main...HEAD`로 센다. Cargo.lock·생성 fixture는 따로 적는다(#8 방식) | PR 작성자 | PR마다 |
| C3 | Swift가 짝 없는 서러게이트 escape를 안 만듦 | S2a 시험: `JSONEncoder`로 `"\u{D800}"`을 담을 수 없음(Swift String이 거부) + 실제 출력 바이트에 `\ud8`가 0건 | SWIFT S2a | 미측정 |
| K1 | 키체인 crate(`security-framework`) | crates.io 페이지에서 라이선스·최근 릴리스·`unsafe` 노출 여부를 확인한다. 개발 서명 빌드에서 add→copy→delete 시험 1회(합성 값만) | FORGE2 E13 | 미확인 |
| K2 | data protection keychain 1차 미사용 | Apple 문서 `kSecUseDataProtectionKeychain`의 요구 권한을 확인해 PR에 URL을 적는다 | FORGE2 E13 | 미확인 |
| A1 | ACP 취소 필드(`stopReason: "cancelled"`) | ACP 공식 스키마의 현재 버전에서 이름을 확인하고, fixture에 한 건 추가 | FORGE R2 | 미확인 |
| B1 | 빈 엔진 권한으로 hardened runtime 실행 | ad-hoc 서명(`codesign -f -o runtime -s -`)으로 엔진을 띄워 initialize fixture가 통과하는지, DYLD 주입이 거절되는지 본다. 공증은 회사 인증서가 생긴 뒤(CEO) | BUILD R3 | 미측정 |
| B2 | `__TEXT` 1바이트 변조 거부 | 시험 코드는 #12에 있음(`oneByteChangeInEngineIsRejected`). `RF_ENGINE_BINARY`=Rust release 바이너리로 돌려, 서명된 복사본의 `__TEXT,__text` 1바이트를 바꾸고 `codesign --verify --strict` 실패 또는 실행 거부를 확인한다 | BUILD R3 | 미측정 |
| B3 | 크기·시작 시간·유휴 메모리 | release universal 바이너리에서 `stat -f%z`, initialize 왕복 시간 중앙값(30회), 유휴 RSS. Bun 바이너리와 같은 조건으로 잰다 | BUILD R3 | 미측정 |
| W1 | Windows 빌드 가능 여부 | `rustup target list --installed`, `cargo check --target x86_64-pc-windows-msvc`. 타깃·링커가 없으면 원인만 기록 | FORGE 1차 | 타깃 설치됨(ARCH 11-28: aarch64·x86_64-apple-darwin, x86_64-pc-windows-msvc, x86_64-unknown-linux-gnu). `cargo check`는 미실행 |
| P1 | tokio 기능 목록 | R2 PR의 `Cargo.toml`과 `cargo tree -e features -i tokio` 출력을 PR에 첨부한다 | FORGE R2 | 미확인 |
| F1 | 자식에게 엔진 fd가 새지 않음 | 엔진이 연 파일의 fd 번호가 자식 `/dev/fd`에 없음 | FORGE2 E9 | 미측정 |

## 12. CEO 결정 필요

- 없음. 이번 승인 범위 안의 설계다. 공개 전환·배포·인증서 사용·유료 API 호출은 하지 않는다.
