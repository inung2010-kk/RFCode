# Codex URL 재연결 소스 검사

`check_retired_codex_url.py`는 삭제한 Codex authorize URL 모듈과 이전 호출 이름이
앱 소스에 다시 나타나는지 검사한다. **소스 검사 보조용이며 보안 동작의 단독 근거가 아님.**
임의 이름의 새 opener나 동적 동작은 검출 범위 밖이다. v2의 폐기 알림 수신 시
protocol incompatible 처리와 브라우저 호출 0회를 확인하는 직접 E2E 시험도 유지해야 한다.

```sh
python3 tools/check_retired_codex_url.py
python3 tools/check_retired_codex_url.py --self-test
```

저장소 경로를 생략하면 스크립트 위치에서 루트를 찾으므로 현재 작업 디렉터리와 무관하다.
다른 소스 복사본을 검사하려면 첫 인자로 해당 루트를 넘긴다. 과거 `BASE` 커밋과
`git show` 의존은 제거했다. 자체 시험은 실행하지 않는 합성 Rust 소스만 만들어
얕은 checkout이나 `.git`이 없는 소스 사본에서도 동작한다. Python 표준 라이브러리만 사용한다.

기존 `tools/check-release.sh`와 desktop `c1_e2e.sh`가 Cargo 빌드·자식 실행 전에
자체 시험과 소스 검사를 순서대로 실행한다. 하나라도 실패하면 기존 shell의
실패 종료 정책으로 후속 단계를 중단한다. 이를 CI 실행 전체나 E2E 통과로 해석하지 않는다.
