# ChatGPT 요금제 연결(ADR 0003) 기능 공백과 PR 분할

작성: ARCH, 2026-12-07. 기준 main `f6fd797`(FORGE 점검 `bf98c31` 뒤 `engine-rust`는 시험 2파일만 바뀜, 아래 [사실]·행 번호는 `f6fd797`에서 확인). main `fca02bc`에서도 `engine-rust` 변경 0건이라 행 번호가 같다(GUARD3 #129 L2).
요청: ATLAS "0005병합 다음". 리뷰: GUARD3. 실계정 시험(T13·T12)은 대표님 승인 전이므로 모든 시험은 모의 서버·모의 app-server·합성 키로 설계한다.

표시: [사실] 코드에서 확인, [추정] 확인 못 함, [제안] ARCH 제안(리뷰·결정 필요).

## 1. "1.0 필수"의 뜻

ADR 0003 §10·§14-1에 따라 이 공급자의 출시 조건은 CEO 결정 전이고, ARCH 권고는 "1.0 빌드에서는 플래그로 끔"이다. 그래서 아래 표의 필수 열은 두 단계로 적는다.

- 켜기 전 필수: 플래그를 켜기 전에(어느 버전이든) 반드시 있어야 한다. 보안·토큰 손실과 관련된 항목.
- 1.0 빌드 필수: 플래그가 꺼진 1.0 빌드에도 있어야 하는 것. 이 공백 목록에는 없다(꺼진 공급자는 `open_kind`가 막는다).

CEO가 §10 (c)가 아닌 (a)·(b)를 고르면 "켜기 전 필수"가 곧 1.0 필수가 된다.

## 2. 코드 확인 결과 ([추정] 두 항목 포함)

| 항목 | 확인 | 근거 |
| --- | --- | --- |
| T2 루프백 콜백 서버 | [사실] 없음. 콜백 쿼리 검사(`Attempt::finish`)만 있고 리스너가 없다 | `engine-rust/src/auth/chatgpt.rs` 3행 "the listener, code exchange and ID token checks come in the next PRs", 139행 `finish`. `src/auth/`에 `TcpListener` 0건 |
| T4 ID 토큰 검증 | [사실] 없음. JWT·RSA crate도 없다 | 같은 파일 3행. `engine-rust/Cargo.toml` 10~16행(의존성은 getrandom·serde·serde_json·sha2·tokio·zeroize뿐) |
| T5·T9 갱신 경합·`earliest_refresh_at` | [사실] 없음. 갱신 코드, 프로세스 간 잠금, 엔진 키체인 저장이 모두 없다 | `src/provider/codex_app_server.rs` 3행 "Refresh, restart and `thread/resume` (§5.4, T8) come later". `src/`에 `flock`·키체인 0건 |
| T8 `thread/resume` | [사실] 없음. `thread/start`만 있다 | `src/provider/codex_app_server/session.rs` 100~104행 |
| T11 두 계정 env 분리 | [사실] 부분. 자식 env는 `env_clear` + 허용 목록 + 호출마다 넘긴 `CODEX_HOME`·`ACCESS_TOKEN`뿐이라 프로세스 단위로는 섞일 길이 없다. 그러나 계정 → (토큰, 홈) 연결 계층과 두 계정 시험이 없다 | `codex_app_server.rs` 26행 `ENV_ALLOW`, 138행 `spawn`의 env 설정. `tests/codex_app_server_proc.rs` 30행은 한 계정만 본다 |

FORGE 목록에 없지만 같은 기능에 필요한 공백([사실]):

| 항목 | 근거 |
| --- | --- |
| G1 HTTP·TLS 클라이언트 없음(코드 교환·갱신·JWKS·등록 모두 필요) | `Cargo.toml` 10~16행. ADR 0001 §8(169행)은 "공급자 이식 PR에서 정한다, 후보 `reqwest`(rustls)·`hyper`" |
| G2 코드 교환·발급 ID 저장(§3.1·§3.4) 없음 | `chatgpt.rs` 3행 |
| G3 엔진 키체인 저장(ADR 0001 §5) 없음 | `src/`에 `security-framework`·`SecItem` 0건 |
| G4 `accounts.json` 쓰기(§4.2) 없음, 읽기만 있음 | `src/connection.rs` 326~331행(`signedIn` 읽기) |
| G5 `_rf/chatgpt/*` 연결 안 됨(E-C3) | `connection.rs` 315~323행: 잠금이 풀려도 `unsupported` |
| G6 T7(`-c` 키 이름) 미확정, 패치 도구·`history.persistence` 미설정 | `codex_app_server.rs` 27행 주석 |

## 3. PR 분할 (각 400줄 이하, 시험 포함)

### 3.0 비누출 공통 규칙(모든 C에 적용, GUARD3 #129 M1)

- 비밀: refresh·access·ID 토큰, 인가 `code`, PKCE verifier, 발급 client 비밀값(있다면).
- 저장은 엔진 키체인(C4)에만 한다. 로그, argv, 오류 문자열, 이벤트, `_rf/*` 응답, 파일(`accounts.json` 포함)에는 0건이다.
- 메모리에서는 `Zeroizing`(또는 그 래퍼)로만 들고, `Debug`·`Display`는 가린다.
- 자식에게는 env `ACCESS_TOKEN`으로만 넘긴다(지금 `codex_app_server.rs` 3행 정책).
- 시험 방식은 모두 같다. 합성 토큰(고정 문자열)을 넣고 해당 출력에서 그 문자열 0건을 확인한다. 아래 표의 "비누출 시험" 열이 C별 대상이다.

| PR | 내용 | 시험 | 의존 | 담당 | 켜기 전 필수 | 비누출 시험 |
| --- | --- | --- | --- | --- | --- | --- |
| C1 | G1 HTTPS 클라이언트 계층: https만, origin 고정(auth.openai.com), 리다이렉트 안 따름, 응답 상한, 오류는 코드만. 엔진 밖 호출은 이 계층 하나로 | 주입한 모의 전송으로 3xx·큰 응답·http 거절 | C1 PR 본문에 공급망 자료(§4-1) | FORGE | 예 | 오류는 코드만. 응답 본문·헤더가 오류에 0건 |
| C2 | T2 루프백 리스너(§3.3): 127.0.0.1, 1455→빈 포트, `GET /auth/callback`만, 8 KiB, `state` 불일치 400 후 대기, 한 번만, 5분, 취소, 고정 HTML | T2 전부, 쿼리 값 되비춤 0 | 없음(std `TcpListener`) | FORGE | 예 | 고정 HTML, 쿼리 값 되비춤 0. `code`가 오류·로그에 0건 |
| C3 | T4 ID 토큰 검증 순수 함수: JWKS 해석, `RS256`만(헤더 `alg` 무시), `iss`·`aud`·`exp`(60초)·`nonce`, `kid` 모르면 1회 재요청 신호, 1시간 캐시 | 합성 JWKS·합성 키로 잘못된 서명·iss·aud·exp·nonce·`alg:none`·HS256 거절 | C1(ring은 C1이 들인다). 네트워크 없음 | FORGE | 예 | 검증 실패 오류·`Debug`에 토큰 원문·claim 값 0건 |
| C4 | G3 엔진 키체인(ADR 0001 §5, generic password) | 키체인 계층 trait + 메모리 구현으로 단위 시험, 실제 키체인은 개발 빌드에서만(T13 범위, 대표님 승인 뒤) | 없음(`security-framework` 승인, §4-3) | FORGE | 예 | trait 오류에 비밀·계정 식별자 평문 0건, 메모리 구현 `Debug`에 비밀 0건 |
| C5 | G4 `accounts.json` 원자적 쓰기·`refresh_state` 표시 + 계정별 잠금(`tokio::sync::Mutex` + `flock`, 10초) | 동시 쓰기, 잘린 파일, 잠금 시간 초과 | 없음 | FORGE | 예 | 합성 토큰을 쓴 뒤 `accounts.json`에 0건 |
| C6 | G2 등록·코드 교환(§3.1·§3.4): discovery, 토큰 요청, `invalid_grant`, 발급 ID 저장, `sub` 불일치, scope 없으면 `plan_enabled=false` | T1, T3, 모의 인가 서버 | C1·C2·C3·C4·C5 | FORGE | 예 | 모의 인가 서버의 합성 토큰·`code`가 오류·이벤트·`_rf` 응답에 0건 |
| C7 | T5·T9 갱신(§5.4): 10분 여유, `earliest_refresh_at` 전에는 갱신 안 함, 회전 확정 규칙(`in_flight`·`pending`), 오류 분류, 백오프 3회 | T5 전부(두 엔진 프로세스, 키체인 쓰기 실패 주입, 응답 직후 kill, 갱신 중 signOut), T9 경계 | C1·C4·C5·C6(발급 `client_id`, GUARD3 #129 L1) | FORGE | 예 | 키체인 쓰기 실패·응답 직후 kill 주입 뒤 오류·백오프 상태에 토큰 0건 |
| C8 | T8 재시작 + `thread/resume`(§5.4 마지막): 턴 사이에만, 같은 `CODEX_HOME`, 턴 중 `unauthorized`는 재전송 없이 끝냄 | 모의 app-server가 재시작 뒤 같은 `threadId`를 이어 가는지, 재전송 0 | 토큰 공급을 trait로 받으면 C7 없이 시작 가능 [제안] | FORGE2 | 예(없으면 약 50분마다 대화가 끊긴다) | 재시작 때 argv에 토큰 0건(env `ACCESS_TOKEN`만) |
| C9 | T11 계정 → (토큰, `CODEX_HOME`) 연결 계층. 계정 수는 N개 일반으로 설계한다(상한은 설정값, §4-4). 시험은 두 계정과 세 계정. T10 확장(계정 B 홈에 A 토큰 0건) | 두 계정 모의 | C5(계정 레코드), C8 | FORGE2 | 예. 단, 1.0을 한 계정으로 제한하면 뒤로 미룰 수 있다(NOVA·CEO) | 계정 B 홈·env에 A 토큰 0건 |
| C10 | G5 E-C3 연결: `_rf/chatgpt/*`를 C6~C9에 연결, `openUrl` 알림, `login/cancel` | `connection_tests`의 `unsupported` 기대를 실제 응답으로 | C6·C7·C9 | FORGE2(엔진), SWIFT(앱 쪽은 별도) | 예 | `openUrl` URL에 `state`·`code_challenge`만, verifier·`code`·토큰 0건. `_rf/chatgpt/*` 응답에 토큰 0건 |
| (진행 중) | G6 T7 키 이름 확정 | 기존 T7 계획 | 없음 | FORGE2 | 예 | 해당 없음(설정 키 이름) |

C4·C7은 400줄을 넘을 수 있다. 넘으면 C4는 trait+메모리 구현 / macOS 구현으로, C7은 갱신 요청·오류 분류 / 회전 확정 규칙으로 나눈다.

바로 시작할 수 있는 것(§4 결정 뒤 C1·C3·C4도 시작 가능): C2(FORGE), C5(FORGE), C8(FORGE2, 토큰 trait 전제), T7(FORGE2). 

## 4. 결정(ATLAS 2026-12-07 "#129 crate")

1. HTTPS: `reqwest`, `default-features = false`, `rustls-tls`, TLS 공급자 `ring`. `native-tls`·OpenSSL은 쓰지 않는다. 리다이렉트 정책 `none`. 지금 `Cargo.lock`에 TLS 스택이 없으므로 C1이 처음 들인다.
   - C1 확인 사항: 고른 `reqwest` 버전의 `rustls-tls` 기능이 실제로 `ring`을 끌어오는지, `aws-lc-rs`가 들어오지 않는지를 `cargo tree -e features -i aws-lc-rs`(0건)과 `-i ring`으로 보인다. 버전에 따라 기본 공급자가 다르다[확인 필요]. 루트 인증서 출처(webpki-roots 내장 대 macOS 시스템 저장소)도 C1 본문에 적는다[확인 필요].
   - C1 PR 본문 필수: `cargo tree` 결과, 버전 고정(`=x.y.z`, `Cargo.lock` 커밋), 라이선스(MIT·Apache-2.0·BSD·ISC·Unicode 계열, ADR 0001 §8), `cargo audit` 결과. 공급망 검토 GUARD3.
2. RS256 검증: `rsa` crate는 쓰지 않는다(RUSTSEC-2023-0071). C1이 들인 `ring`의 `signature::RSA_PKCS1_2048_8192_SHA256`으로 검증만 한다. ARCH 확인: 막는 이유 없음.
   - JWKS의 `n`·`e`는 `ring::signature::RsaPublicKeyComponents { n, e }.verify(...)`로 바로 쓴다. DER 변환이 필요 없다. 2048비트 미만 키는 이 알고리즘이 거절하므로 따로 검사하지 않는다. `n`의 앞자리 0 바이트 처리는 `ring` 버전에 따라 다를 수 있다[검증 필요, GUARD3 #129 L3]. C3은 넘기기 전에 앞자리 0을 지우고, 앞자리 0이 붙은 `n` 시험 사례로 검증 성공을 확인한다.
   - `ring`을 `Cargo.toml`에 직접 의존으로 적는다(전이 의존에 기대지 않음). 버전은 `rustls`가 쓰는 것과 같게 고정해 두 벌이 들어오지 않게 한다(`cargo tree -d`로 확인).
   - base64url 해석(JWT 세 조각, `n`·`e`): 새 crate를 넣지 않고 작은 함수로 쓰고 시험한다[제안]. `reqwest`가 이미 `base64`를 끌어오면 C3에서 직접 의존으로 적어도 된다. C3 본문에서 둘 중 하나를 밝힌다.
   - 시험(C3): 합성 RSA 키는 시험 고정 자료로 둔다(실키 아님). `alg` 헤더가 `none`·`HS256`·`RS512`여도 RS256 검증 경로만 탄다. 1024비트 키 거절. 앞자리 `0x00`이 붙은 `n`으로 검증 성공.
3. 키체인: `security-framework` 승인. generic password(`SecItemAdd`·`CopyMatching`·`Update`·`Delete`)만 쓴다. 인터넷 비밀번호·인증서·키 생성 API는 쓰지 않는다. 버전 고정·라이선스·`cargo audit`는 C4 본문에.
4. 1.0 계정 수와 1.0에서 플래그를 켤지는 대표님 결정 항목이다. 그때까지 C9는 N개 일반으로 설계한다: 계정 목록·활성 계정·계정별 `CODEX_HOME`을 개수 가정 없이 다루고, 상한이 정해지면 상수 하나로 막는다. 시험은 2개와 3개 계정으로 섞임 0을 확인한다.

담당 순서(ATLAS 전달): FORGE는 #128 판정 대응 뒤 C2·C5, FORGE2는 공백 2~5 PR 뒤 C8·T7.

## 5. 범위 밖

- T12 실계정 E2E, T13 키체인 접근 창: 대표님 승인 뒤.
- 출시 조건(ADR 0003 §10): CEO 결정.
- 앱(Swift) 화면: 이미 있는 `ChatGPTStatus`가 `_rf/chatgpt/*` 응답을 기다린다(`apps/macos/Sources/RFCodeUI/Connection/ChatGPTStatus.swift` 157행). C10 뒤 SWIFT·PIXEL 확인.
