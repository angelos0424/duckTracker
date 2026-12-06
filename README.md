# duckTracker

Rust와 iced 데스크톱 앱입니다. Downloads 탭에서 SQLite 기록을 조회하고 필터·정렬·페이지 이동·새로고침하거나, 세부 정보에서 종료된 기록 하나를 확인 후 삭제할 수 있습니다. 삭제는 DB에만 적용되며 미디어 파일을 열거나 지우지 않습니다. ‘Checked only’는 다운로드 완료가 아닙니다.

## 실행

```sh
cargo run --locked
# 별도 테스트 프로필로 실행
cargo run --locked -- --profile ./test-profile
cargo test --locked
```

기본 저장 위치는 OS의 로컬 앱 데이터 디렉터리 아래 `ducktracker-rust/history/history.sqlite3`입니다(Linux: `$XDG_DATA_HOME`, 기본 `~/.local/share`). 기존 Electron DB를 자동 탐색하거나 그 자리에서 변환하지 않습니다. 손상됐거나 지원하지 않는 DB는 초기화하지 않고 오류를 표시합니다.

### Electron 기록을 별도 프로필로 가져오기

먼저 Electron을 종료하고 일관된 백업을 확보하세요. WAL을 사용하는 중에 `app.db`만 파일 복사한 사본은 사용하지 마세요. 다음 예시는 **합성/테스트 DB**의 경로입니다.

```sh
cargo run --locked -- --import-electron ./fixtures/app.db --profile ./imported-profile
cargo run --locked -- --profile ./imported-profile
```

첫 명령은 원본을 읽기 전용으로 열고 SQLite backup API로 스냅샷을 만든 뒤 종료합니다. 아카이브의 v1/v2 스키마와 reindex 이후의 열 순서를 인식하며, 필요한 경우 **사본에서만** v2를 적용합니다. 기존 프로필을 덮어쓰지 않습니다. 행 ID·`url_id`·상태·파일 경로를 보존하며, v2의 `settings` 값은 불투명한 데이터로 보존합니다. 사용자 정의 스키마는 지원하지 않습니다.

## 구현 범위

- 최초 조회 및 새로고침은 기본 10행(5/10/25/50 선택)과 별도 상태별 집계를 읽습니다. 기본 정렬은 `start_time DESC, id DESC`입니다. Downloads가 열려 있으면 다른 연결의 커밋을 1초 간격으로 감지해 현재 페이지만 갱신합니다.
- 현재 프로필에 실제 작업을 넣는 다운로드 엔진·확장 통신은 아직 연결되지 않았습니다. Settings 편집, URL/파일 열기, 중단·재시도, 트레이와 알림은 이번 구현 범위가 아닙니다.
- 저장소 API, 측정 재현법 및 검증 결과: [history handoff](docs/history-handoff.md). 기준 사양: [#30](https://github.com/angelos0424/duckTracker/issues/30), [#35](https://github.com/angelos0424/duckTracker/issues/35), [#36](https://github.com/angelos0424/duckTracker/issues/36). 기존 전체 앱: [보존된 Electron 브랜치](https://github.com/angelos0424/duckTracker/tree/archive/electron-main).
