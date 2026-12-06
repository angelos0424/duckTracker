# duckTracker

Rust와 iced 데스크톱 앱입니다. Downloads 탭에서 SQLite 기록을 조회하고 필터·정렬·페이지 이동·새로고침하거나, 세부 정보에서 종료된 기록 하나를 확인 후 삭제할 수 있습니다. 삭제는 DB에만 적용되며 미디어 파일을 지우지 않습니다. 직접 입력과 페어링된 Chrome 확장이 같은 대기열을 사용합니다. ‘Checked only’는 다운로드 완료가 아닙니다.

## 실행

```sh
cargo run --locked
# 별도 테스트 프로필로 실행
cargo run --locked -- --profile ./test-profile
cargo test --locked
# 실제 앱 어댑터 + SQLite + 인증된 HTTP/WS + 테스트용 자식 프로세스
cargo test --locked --test production_adapter
```

기본 저장 위치는 OS의 로컬 앱 데이터 디렉터리 아래 `ducktracker-rust/history/history.sqlite3`입니다(Linux: `$XDG_DATA_HOME`, 기본 `~/.local/share`). 기존 Electron DB를 자동 탐색하거나 그 자리에서 변환하지 않습니다. 손상됐거나 지원하지 않는 DB는 초기화하지 않고 오류를 표시합니다.

### Electron 기록을 별도 프로필로 가져오기

먼저 Electron을 종료하고 일관된 백업을 확보하세요. WAL을 사용하는 중에 `app.db`만 파일 복사한 사본은 사용하지 마세요. 다음 예시는 **합성/테스트 DB**의 경로입니다.

```sh
cargo run --locked -- --import-electron ./fixtures/app.db --profile ./imported-profile
cargo run --locked -- --profile ./imported-profile
```

첫 명령은 원본을 읽기 전용으로 열고 SQLite backup API로 스냅샷을 만든 뒤 종료합니다. 아카이브의 v1/v2 스키마와 reindex 이후의 열 순서를 인식하며, 필요한 경우 **사본에서만** v2를 적용합니다. 기존 프로필을 덮어쓰지 않습니다. 행 ID·`url_id`·상태·파일 경로를 보존하며, v2의 `settings` 값은 불투명한 데이터로 보존합니다. 사용자 정의 스키마는 지원하지 않습니다.

가져온 설정 때문에 앱을 시작하지 못하거나 **Interrupted** 기록이 남아 있다면 [가져온 설정과 중단된 작업 복구](docs/import-recovery.md)를 참고하세요. 사본에서 취소로 표시하는 것과 다시 다운로드하는 것은 별도 동작입니다.

## 다운로드와 확장 연결

- 앱은 PATH에 설치된 `yt-dlp`를 사용합니다. 특정 설치본은 `DUCKTRACKER_YT_DLP`에 **절대 경로**로 지정하세요. ffmpeg가 필요한 포맷은 ffmpeg도 PATH에 있어야 합니다. 실행 파일이 없어도 기록과 체크는 사용할 수 있습니다.
- 출력 폴더의 파일시스템은 **하드 링크**를 지원해야 합니다. 기존 파일을 덮어쓰지 않고 검증된 결과만 게시하기 위한 조건입니다. 지원하지 않거나 같은 이름의 파일이 이미 있으면 다운로드를 실패로 표시합니다.
- Downloads에서 **Add download…**를 누르면 유효한 클립보드 주소만 입력란에 채웁니다. 주소를 직접 입력하거나 **Paste**로 갱신하고 Queue로 접수하세요. **Cancel**은 접수하지 않습니다. `watch?v=VIDEO&list=LIST`는 동영상 하나이며, 전체 목록은 `/playlist?list=LIST`로 지정합니다. 동일 콘텐츠를 다시 접수해도 기존 작업을 반환합니다. Details에서 진행 중인 작업을 취소하거나 실패·취소된 작업을 명시적으로 재시도할 수 있습니다.
- Settings에서 출력 폴더·템플릿·화질·동시 작업 수를 저장하세요. 변경은 다음에 시작할 작업부터 적용됩니다. 확장은 기본적으로 꺼져 있습니다. [확장 빌드 및 설치](chrome_extension/README.md) 후 로컬에서 확인한 확장 ID와 포트를 입력하고 **Save settings → Apply → Pair extension → Copy code**를 선택하세요. 확장 옵션에 표시된 루프백 주소와 코드를 입력합니다. **Revoke**는 기존 연결을 해제합니다. 포트 변경 성공 후에는 다시 페어링해야 하며, 바인딩 실패 시 기존 연결과 설정은 유지됩니다.
- 프로필 하나에는 작업 실행 소유자가 하나뿐입니다. 기록 행 ID, 엔진 시도, 공개 시도/리비전을 같은 트랜잭션에 기록합니다. 작업 도중 앱을 정상 종료하면 소유한 프로세스를 정리하고 재시작 시 새 시도로 복구합니다. 가져온 Electron 기록은 보존하며, Rust 소유권 근거가 없는 `downloading` 행은 자동 실행하지 않습니다. 프라이빗 영수증, 경로, 프로세스 정보는 확장에 보내지 않습니다.
- 페이지 기본 크기 10(선택 5/10/25/50), 기본 정렬 `start_time DESC, id DESC`. 현재 작업만 메모리로 복구하고 종료 기록은 개별 조회합니다. 진행률만 변하면 보이는 행만 수정하고, 상태 변화 등으로 목록이 달라지면 현재 페이지와 집계를 다시 읽습니다. URL은 검증된 YouTube 주소만, 미디어는 앱이 직접 발행한 지원 형식만 엽니다.

같은 프로필을 다시 실행하면 새 DB·엔진을 열지 않고 기존 창을 표시하고 포커스를 요청합니다. 트레이가 없으면 창을 숨기지 않습니다. 트레이의 Restart와 상단 Restart server는 앱이나 다운로드가 아니라 연결 서버만 다시 시작합니다(다시 페어링 필요). Settings에서 한국어/영어, 폴더 선택, 알림·트레이 설정 및 기본값 복원을 확인 후 적용할 수 있습니다. 설치한 yt-dlp·ffmpeg 버전 표시와 수동 업데이트 조회를 지원합니다. 도구를 설치하지는 않습니다.

검증 방법과 한계: [통합 어댑터](docs/desktop-integration.md). [기록 인수 및 측정](docs/history-handoff.md)은 통합 전 버전의 결과입니다.
