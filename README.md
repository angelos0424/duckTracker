# duckTracker

Rust와 iced로 만든 독립 실행형 데스크톱 앱의 기본 틀입니다. Downloads와 Settings 탭을 전환할 수 있으며, 각 화면에는 아직 사용할 수 있는 기능이 없다는 안내가 표시됩니다.

## 실행 및 테스트

루트에 `Cargo.lock`이 준비된 상태에서 다음 명령을 실행합니다. `--locked`는 잠금 파일을 새로 만들거나 변경해야 하면 명령을 실패시킵니다.

```sh
cargo run --locked
cargo test --locked
```

테스트는 창을 띄우지 않고 기본 탭과 양방향 탭 전환을 확인합니다.

## 범위와 이력

현재 범위는 데스크톱 창과 탭 전환입니다. Chrome 확장의 소스는 `chrome_extension/`에 그대로 있지만 이 앱과 통신하지는 않습니다. 이 버전은 사용자 SQLite DB를 열거나 변경하지 않으며, 향후 다운로드 엔진으로 유지할 `yt-dlp`도 아직 실행하지 않습니다.

기존 기능이 필요하면 [보존된 Electron 브랜치](https://github.com/angelos0424/duckTracker/tree/archive/electron-main)를 사용하세요. 재구현 범위는 [기획 이슈 #30](https://github.com/angelos0424/duckTracker/issues/30)에서 확인할 수 있습니다.
